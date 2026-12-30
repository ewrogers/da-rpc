//! Opt-in gateway verification and travel over confirmed, one-way map links.

pub(super) mod follow;
mod graph;
pub(super) mod loot;
pub(super) mod melee;
pub(super) mod patrol;
pub(super) mod progress;
pub(super) mod routes;
mod storage;
pub(super) mod terrain;
pub(super) mod tile;
mod walk;
pub(super) mod waypoint;

use super::{ApiError, ApiState, Destination, Server, commands, movement, snapshot, wait};
use crate::{registry::ClientIdentity, state::prior_character, stream::EventObservation};
use axum::http::StatusCode;
use darpc_model::{ClientLifecycle, ClientSnapshot};
pub(super) use graph::Gateway;
pub(super) use progress::Progress;
use progress::{Finished, Trip};
use rmcp::{
    schemars,
    service::{RequestContext, RoleServer},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, VecDeque},
    num::NonZeroU64,
    sync::{Arc, Mutex},
};
use tokio::{
    sync::{broadcast, watch},
    time::{Duration, Instant},
};

fn conflict(pid: u32, code: &str, message: &str) -> ApiError {
    ApiError::new(StatusCode::CONFLICT, code, message, Some(pid))
}

fn invalid(pid: u32, message: &str) -> ApiError {
    ApiError::new(
        StatusCode::BAD_REQUEST,
        "invalid_travel",
        message,
        Some(pid),
    )
}

#[derive(
    Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(deny_unknown_fields)]
#[schemars(inline)]
pub(super) struct Position {
    #[schemars(range(min = 0, max = 65535))]
    pub(super) map_id: u32,
    #[schemars(range(min = 0, max = 65535))]
    pub(super) x: i32,
    #[schemars(range(min = 0, max = 65535))]
    pub(super) y: i32,
}

impl Position {
    pub(super) fn read(s: &ClientSnapshot) -> Option<Self> {
        let map = s.character.as_ref()?.location.as_ref()?;
        let pos = Self {
            map_id: map.id,
            x: map.x?,
            y: map.y?,
        };
        (s.lifecycle == ClientLifecycle::InGame
            && pos.valid()
            && pos.x < map.width
            && pos.y < map.height)
            .then_some(pos)
    }

    fn valid(self) -> bool {
        u16::try_from(self.map_id).is_ok()
            && u16::try_from(self.x).is_ok()
            && u16::try_from(self.y).is_ok()
    }

    fn adjacent(self, other: Self) -> bool {
        self.map_id == other.map_id
            && movement::tile_distance(self.x, self.y, other.x, other.y) == 1
    }

    fn tile(self) -> Destination {
        Destination {
            x: self.x,
            y: self.y,
        }
    }
}

fn position(pid: u32, current: &ClientSnapshot) -> Result<Position, ApiError> {
    Position::read(current).ok_or_else(|| {
        conflict(
            pid,
            "position_unavailable",
            "A confirmed in-game map and position are required",
        )
    })
}

fn current(state: &ApiState, identity: ClientIdentity) -> Result<Arc<ClientSnapshot>, ApiError> {
    let registry = state.snapshot();
    snapshot::current(wait::selected(&registry, identity)?).map(Arc::clone)
}

#[derive(Clone, Copy, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(super) enum Recording {
    PendingConfirmation { probe_id: u64, gateway: Gateway },
    Recorded { probe_id: u64, gateway: Gateway },
}

#[derive(Deserialize, schemars::JsonSchema)]
#[schemars(extend("unevaluatedProperties" = false))]
pub(super) struct RecordMapExit {
    client: String,
    #[serde(flatten)]
    action: RecordingAction,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum RecordingAction {
    /// Move one cardinal step onto the specified adjacent exit. Never saves a gateway.
    Probe {
        /// Required current map ID.
        map_id: u16,
        x: u16,
        y: u16,
        /// For a known timed doorway, wait up to 50 seconds while stationary on the exit.
        #[serde(default)]
        delayed: bool,
    },
    /// Save a reviewed permanent gateway only. Never confirm a scroll, spell or temporary rift.
    Confirm {
        probe_id: NonZeroU64,
        /// The reviewed landing map ID from the probe.
        arrival_map_id: u16,
    },
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct MapQuery {
    client: String,
    /// Defaults to the current map.
    map_id: Option<u16>,
}

#[derive(Serialize)]
pub(super) struct Exits {
    map_id: u32,
    exits: Vec<Gateway>,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(extend(
    "dependentRequired" = {"x":["y"],"y":["x"]},
    "oneOf" = [
        {"required":["map_id"],"not":{"required":["waypoint"]}},
        {"required":["waypoint"],"not":{"anyOf":[{"required":["map_id"]},{"required":["x"]},{"required":["y"]}]}}
    ]
))]
pub(super) struct TravelTarget {
    client: String,
    /// Destination map ID. Omit when using a waypoint.
    map_id: Option<u16>,
    /// Exact saved waypoint name. Omit map_id, x and y.
    #[schemars(length(min = 1, max = 64))]
    waypoint: Option<String>,
    /// Optional final zero-based tile. Supply both x and y.
    x: Option<u16>,
    y: Option<u16>,
}

#[derive(Clone, Serialize)]
pub(super) struct Plan {
    start: Position,
    #[serde(skip_serializing_if = "Option::is_none")]
    waypoint: Option<String>,
    map_id: u32,
    destination: Option<Destination>,
    gateways: Vec<Gateway>,
}

#[derive(Serialize)]
pub(super) struct Started {
    travel_id: u64,
    plan: Plan,
}

#[derive(Clone, Debug, Serialize)]
pub(super) struct Completed {
    pub(super) travel_id: u64,
    pub(super) position: Position,
}

#[derive(Clone, Debug, Serialize)]
pub(super) struct Failed {
    pub(super) travel_id: u64,
    pub(super) reason: String,
    message: String,
}

#[derive(Clone, Debug, Serialize)]
pub(super) struct Recorded {
    pub(super) probe_id: u64,
    pub(super) gateway: Gateway,
}

#[derive(Clone, Debug)]
pub(super) enum Notice {
    Route(routes::Change),
    Recording(routes::Recording),
    Patrol(patrol::Status),
    Follow(follow::Status),
    Recorded(Recorded),
    LegCompleted(Progress),
    WaitingAtExit(Progress),
    Completed(Completed),
    Failed(Failed),
}

#[derive(Clone, Debug)]
pub(super) struct Report {
    pub(super) identity: ClientIdentity,
    pub(super) observation: EventObservation,
    pub(super) notice: Notice,
}

struct Candidate {
    id: u64,
    gateway: Gateway,
    observed: Instant,
    character_id: Option<u32>,
    character_name: Option<String>,
    world: u32,
}

struct Active {
    patrol: Option<patrol::Control>,
    follow: Option<(Report, follow::Status)>,
    stop: watch::Sender<bool>,
    trip: Option<Trip>,
}

#[derive(Default)]
struct Sessions {
    recorders: BTreeMap<ClientIdentity, routes::Recorder>,
    route_events: VecDeque<Report>,
    patrols: VecDeque<Report>,
    follows: VecDeque<Report>,
    next: u64,
    active: BTreeMap<ClientIdentity, Active>,
    pending: BTreeMap<ClientIdentity, Candidate>,
    recent: VecDeque<Finished>,
}

#[derive(Clone)]
pub(super) struct Travel {
    store: storage::Store<graph::Graph>,
    waypoints: storage::Store<waypoint::Waypoints>,
    routes: storage::Store<routes::Library>,
    sessions: Arc<Mutex<Sessions>>,
    reports: broadcast::Sender<Report>,
}

impl Default for Travel {
    fn default() -> Self {
        Self {
            store: storage::Store::default(),
            waypoints: storage::Store::default(),
            routes: storage::Store::default(),
            sessions: Arc::new(Mutex::new(Sessions {
                next: chrono::Utc::now().timestamp_micros().unsigned_abs(),
                ..Sessions::default()
            })),
            reports: broadcast::channel(128).0,
        }
    }
}

// Releasing a request, including a dropped probe, must release its client slot.
struct Permit {
    sessions: Arc<Mutex<Sessions>>,
    identity: ClientIdentity,
    cancel: watch::Receiver<bool>,
    released: bool,
}

impl Drop for Permit {
    fn drop(&mut self) {
        if self.released {
            return;
        }
        self.sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .active
            .remove(&self.identity);
    }
}

impl Travel {
    fn sessions(&self) -> std::sync::MutexGuard<'_, Sessions> {
        self.sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn reserve(
        &self,
        identity: ClientIdentity,
        plan: Option<&Plan>,
    ) -> Result<(u64, Permit), ApiError> {
        let mut sessions = self.sessions();
        if sessions.active.contains_key(&identity) || sessions.active.len() >= 32 {
            return Err(conflict(
                identity.pid,
                "travel_busy",
                "A patrol, follow, trip, probe or route submission is active or all travel slots are busy",
            ));
        }
        let (tx, cancel) = watch::channel(false);
        sessions.next += 1;
        let trip = plan.map(|plan| Trip::new(sessions.next, plan));
        sessions.active.insert(
            identity,
            Active {
                stop: tx,
                trip,
                patrol: None,
                follow: None,
            },
        );
        Ok((
            sessions.next,
            Permit {
                sessions: self.sessions.clone(),
                identity,
                cancel,
                released: false,
            },
        ))
    }

    pub(super) fn cancel(&self, identity: ClientIdentity) {
        if let Some(active) = self.sessions().active.get(&identity) {
            active.stop.send_replace(true);
        }
    }

    fn finish(&self, mut permit: Permit, snapshot: &ClientSnapshot, notice: Notice) {
        let identity = permit.identity;
        let report = Report {
            identity,
            observation: EventObservation::from_snapshot(identity.pid, identity, snapshot),
            notice,
        };
        let mut sessions = self.sessions();
        if sessions.recent.len() == 64 {
            sessions.recent.pop_front();
        }
        // Make the completed history visible and release the slot atomically.
        let trip = sessions.active.remove(&identity).and_then(|a| a.trip);
        permit.released = true;
        let position = match &report.notice {
            Notice::Completed(r) => Some(r.position),
            _ => Position::read(snapshot),
        };
        sessions.recent.push_back(Finished {
            report: report.clone(),
            trip,
            position,
        });
        let _ = self.reports.send(report);
    }

    pub(super) fn subscribe(
        &self,
        identity: ClientIdentity,
        replay: bool,
        matches: impl Fn(&Report) -> bool,
    ) -> (Option<Report>, broadcast::Receiver<Report>) {
        if !replay {
            return (None, self.reports.subscribe());
        }
        let sessions = self.sessions();
        // Search a trip's milestones before its terminal notice. A trip can fail
        // after the requested leg was already completed.
        let active = sessions
            .active
            .get(&identity)
            .and_then(|a| a.trip.as_ref())
            .into_iter()
            .flat_map(|trip| &trip.milestones);
        let finished = sessions
            .recent
            .iter()
            .rev()
            .filter(|done| done.report.identity == identity)
            .flat_map(|done| {
                done.trip
                    .iter()
                    .flat_map(|trip| &trip.milestones)
                    .chain([&done.report])
            });
        let started = sessions
            .active
            .get(&identity)
            .and_then(|a| a.follow.as_ref())
            .map(|(r, _)| r);
        let recent = active
            .chain(finished)
            .chain(started)
            .chain(sessions.route_events.iter().rev())
            .chain(sessions.patrols.iter().rev())
            .chain(sessions.follows.iter().rev())
            .find(|r| matches(r))
            .cloned();
        (recent, self.reports.subscribe())
    }
}

impl MapQuery {
    fn resolve(&self, server: &Server) -> Result<(u32, u32), ApiError> {
        let (identity, snapshot) = snapshot::resolve(&server.state, &self.client)?;
        let map_id = match self.map_id {
            Some(id) => u32::from(id),
            None => position(identity.pid, &snapshot)?.map_id,
        };
        Ok((identity.pid, map_id))
    }
}

pub(super) async fn exits(server: &Server, args: MapQuery) -> Result<Exits, ApiError> {
    let (pid, map_id) = args.resolve(server)?;
    let mut exits = server.travel.store.read(pid).await?.exits;
    exits.retain(|e| e.exit.map_id == map_id);
    Ok(Exits { map_id, exits })
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct DeleteMapExit {
    client: String,
    /// Copy one complete entry from get_map_exits, including delayed when present.
    gateway: Gateway,
}

pub(super) async fn delete_exit(server: &Server, args: DeleteMapExit) -> Result<Gateway, ApiError> {
    let (identity, _) = snapshot::resolve(&server.state, &args.client)?;
    let pid = identity.pid;
    server
        .travel
        .store
        .update(pid, move |graph| graph.remove(pid, args.gateway))
        .await
}

#[derive(Serialize)]
pub(super) struct ReachableMaps {
    from_map_id: u32,
    maps: Vec<ReachableMap>,
}

#[derive(Serialize)]
struct ReachableMap {
    map_id: u32,
    crossings: usize,
    waypoints: Vec<String>,
}

pub(super) async fn reachable(server: &Server, args: MapQuery) -> Result<ReachableMaps, ApiError> {
    let (pid, from_map_id) = args.resolve(server)?;
    let (graph, saved) = tokio::try_join!(
        server.travel.store.read(pid),
        server.travel.waypoints.read(pid)
    )?;
    let mut names = BTreeMap::<_, Vec<_>>::new();
    for w in saved.waypoints {
        names.entry(w.position.map_id).or_default().push(w.name);
    }
    let maps = graph::reachable(from_map_id, &graph.exits)
        .into_iter()
        .map(|(crossings, map_id)| ReachableMap {
            map_id,
            crossings,
            waypoints: names.remove(&map_id).unwrap_or_default(),
        })
        .collect();
    Ok(ReachableMaps { from_map_id, maps })
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(extend("oneOf" = [{"required":["route"]},{"required":["map_id","tiles"]}]))]
pub(super) struct WalkRoute {
    client: String,
    /// Saved route name instead of map_id and tiles.
    route: Option<String>,
    map_id: Option<u16>,
    /// Start at the current tile. Each following tile must be a unique cardinal neighbor.
    #[schemars(length(min=1,max=darpc_protocol::MAX_WALK_ROUTE_TILES))]
    tiles: Option<Vec<Destination>>,
}

pub(super) async fn walk_route(
    server: &Server,
    args: WalkRoute,
) -> Result<super::CommandStatus, ApiError> {
    let (_, identity, initial) = commands::action_client(&server.state, &args.client)?;
    // Hold the same slot as trips and probes until route submission finishes.
    let (_, _permit) = server.travel.reserve(identity, None)?;
    let named = args.route.is_some();
    let route = match (args.route, args.map_id, args.tiles) {
        (Some(name), None, None) => {
            let saved = routes::resolve(server, identity.pid, &name).await?;
            movement::RouteOptions {
                map_id: saved.map_id,
                tiles: saved.tiles,
            }
        }
        (None, Some(map), Some(tiles)) => movement::RouteOptions {
            map_id: map.into(),
            tiles,
        },
        _ => {
            return Err(invalid(
                identity.pid,
                "Supply route or both map_id and tiles",
            ));
        }
    };
    let current = current(&server.state, identity)?;
    if named && prior_character(Some(&initial), &current).is_none() {
        return Err(conflict(
            identity.pid,
            "travel_state_changed",
            "Character changed before route submission",
        ));
    }
    let request = super::WalkOptions::Route(movement::WalkRouteOptions { route });
    movement::start_walk_for(&server.state, identity, &current, request).await
}

pub(super) async fn record(
    server: &Server,
    args: RecordMapExit,
    context: RequestContext<RoleServer>,
) -> Result<Recording, ApiError> {
    let (identity, initial) = snapshot::resolve(&server.state, &args.client)?;
    let pid = identity.pid;
    let here = position(pid, &initial)?;
    let travel = &server.travel;
    let (id, mut permit) = travel.reserve(identity, None)?;
    match args.action {
        RecordingAction::Probe {
            map_id,
            x,
            y,
            delayed,
        } => {
            let exit = Position {
                map_id: map_id.into(),
                x: x.into(),
                y: y.into(),
            };
            if !here.adjacent(exit) {
                return Err(invalid(
                    pid,
                    "Probe one adjacent cardinal tile on the current map",
                ));
            }
            movement::validate_destination(pid, &initial, exit.tile())?;
            travel.sessions().pending.remove(&identity);
            let landing = tokio::select! {
                biased;
                () = server.shutdown.clone().cancelled() => return Err(wait::stream_error(pid)),
                () = context.ct.cancelled() => return Err(wait::stream_error(pid)),
                _ = permit.cancel.changed() => return Err(conflict(pid,"travel_cancelled","Probe cancelled")),
                result = walk::cross(server, identity, &initial, here, exit, delayed, None) => result?,
            };
            let arrival = position(pid, &landing)?;
            let observed = current(&server.state, identity)?;
            let character = prior_character(Some(&initial), &observed)
                .filter(|_| Position::read(&observed) == Some(arrival))
                .ok_or_else(|| {
                    conflict(pid, "unverified_exit", "The landing changed before review")
                })?;
            let gateway = Gateway {
                approach: here,
                exit,
                arrival,
                delayed,
            };
            let mut sessions = travel.sessions();
            sessions
                .pending
                .retain(|_, c| c.observed.elapsed() < Duration::from_secs(120));
            if sessions.pending.len() >= 64 {
                return Err(conflict(
                    pid,
                    "probe_limit",
                    "Too many pending gateway reviews",
                ));
            }
            sessions.pending.insert(
                identity,
                Candidate {
                    id,
                    gateway,
                    observed: Instant::now(),
                    character_id: character.id,
                    character_name: character.name.clone(),
                    world: observed.world_generation,
                },
            );
            Ok(Recording::PendingConfirmation {
                probe_id: id,
                gateway,
            })
        }
        RecordingAction::Confirm {
            probe_id,
            arrival_map_id,
        } => {
            let gateway = {
                let sessions = travel.sessions();
                sessions
                    .pending
                    .get(&identity)
                    .filter(|c| {
                        c.id == probe_id.get()
                            && c.observed.elapsed() < Duration::from_secs(120)
                            && c.gateway.arrival == here
                            && here.map_id == u32::from(arrival_map_id)
                            && c.world == initial.world_generation
                            && initial.character.as_ref().is_some_and(|ch| {
                                ch.id == c.character_id
                                    && ch.name == c.character_name
                                    && !ch.is_walking
                            })
                    })
                    .map(|c| c.gateway)
                    .ok_or_else(|| {
                        conflict(
                            pid,
                            "stale_probe",
                            "Review a recent crossing on the same character and landing tile",
                        )
                    })?
            };
            travel
                .store
                .update(pid, move |graph| graph.insert(pid, gateway))
                .await?;
            travel.sessions().pending.remove(&identity);
            travel.finish(
                permit,
                &initial,
                Notice::Recorded(Recorded {
                    probe_id: probe_id.get(),
                    gateway,
                }),
            );
            Ok(Recording::Recorded {
                probe_id: probe_id.get(),
                gateway,
            })
        }
    }
}

async fn prepare(
    server: &Server,
    target: TravelTarget,
) -> Result<(ClientIdentity, Arc<ClientSnapshot>, Plan), ApiError> {
    let (identity, initial) = snapshot::resolve(&server.state, &target.client)?;
    let pid = identity.pid;
    let start = position(pid, &initial)?;
    let (map_id, destination, waypoint) = match (target.map_id, target.x, target.y, target.waypoint)
    {
        (None, None, None, Some(name)) => {
            let saved = waypoint::resolve(server, pid, &name).await?;
            (
                saved.position.map_id,
                Some(saved.position.tile()),
                Some(saved.name),
            )
        }
        (Some(map), None, None, None) => (map.into(), None, None),
        (Some(map), Some(x), Some(y), None) => (
            map.into(),
            Some(Destination {
                x: x.into(),
                y: y.into(),
            }),
            None,
        ),
        _ => {
            return Err(invalid(
                pid,
                "Supply only waypoint, or map_id with optional x and y together",
            ));
        }
    };
    if let Some(tile) = destination
        && start.map_id == map_id
    {
        movement::validate_destination(pid, &initial, tile)?;
    }
    let gateways = if start.map_id == map_id {
        Vec::new()
    } else {
        let exits = server.travel.store.read(pid).await?.exits;
        graph::route(pid, start.map_id, map_id, &exits)?
    };
    Ok((
        identity,
        initial,
        Plan {
            start,
            waypoint,
            map_id,
            destination,
            gateways,
        },
    ))
}

pub(super) async fn plan(server: &Server, target: TravelTarget) -> Result<Plan, ApiError> {
    prepare(server, target).await.map(|(_, _, plan)| plan)
}

pub(super) async fn start(server: &Server, target: TravelTarget) -> Result<Started, ApiError> {
    let (identity, initial, plan) = prepare(server, target).await?;
    let (travel_id, mut permit) = server.travel.reserve(identity, Some(&plan))?;
    server.travel.sessions().pending.remove(&identity);
    let server = server.clone();
    let job = plan.clone();
    tokio::spawn(async move {
        let pid = identity.pid;
        let result = tokio::select! {
            biased;
            () = server.shutdown.clone().cancelled() => return,
            _ = permit.cancel.changed() => Err(conflict(pid,"travel_cancelled","Travel cancelled")),
            () = tokio::time::sleep(Duration::from_secs(60)) => Err(conflict(pid,"travel_timeout","Trip exceeded 60 seconds")),
            result = walk::execute(&server, identity, &initial, job) => result,
        };
        let notice = match result {
            Ok(position) => Notice::Completed(Completed {
                travel_id,
                position,
            }),
            Err(error) => Notice::Failed(Failed {
                travel_id,
                reason: error.body.error.code,
                message: error.body.error.message,
            }),
        };
        if let Ok(latest) = current(&server.state, identity) {
            server.travel.finish(permit, &latest, notice);
        }
    });
    Ok(Started { travel_id, plan })
}
