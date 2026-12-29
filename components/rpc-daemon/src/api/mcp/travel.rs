//! Opt-in gateway verification and travel over confirmed, one-way map links.

mod graph;
mod walk;

use super::{ApiError, ApiState, Destination, Server, commands, movement, snapshot, wait};
use crate::{registry::ClientIdentity, state::prior_character, stream::EventObservation};
use axum::http::StatusCode;
use darpc_model::{ClientLifecycle, ClientSnapshot};
pub(super) use graph::Gateway;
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

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Position {
    pub(super) map_id: u32,
    pub(super) x: i32,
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
pub(super) struct GetMapExits {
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
#[schemars(extend("dependentRequired" = {"x":["y"],"y":["x"]}))]
pub(super) struct TravelTarget {
    client: String,
    /// Destination map ID.
    map_id: u16,
    /// Optional final zero-based tile. Supply both x and y.
    x: Option<u16>,
    y: Option<u16>,
}

#[derive(Clone, Serialize)]
pub(super) struct Plan {
    start: Position,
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
    Recorded(Recorded),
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

#[derive(Default)]
struct Sessions {
    next: u64,
    active: BTreeMap<ClientIdentity, watch::Sender<bool>>,
    pending: BTreeMap<ClientIdentity, Candidate>,
    recent: VecDeque<Report>,
}

#[derive(Clone)]
pub(super) struct Travel {
    store: graph::Store,
    sessions: Arc<Mutex<Sessions>>,
    reports: broadcast::Sender<Report>,
}

impl Default for Travel {
    fn default() -> Self {
        Self {
            store: graph::Store::default(),
            sessions: Arc::new(Mutex::new(Sessions {
                next: chrono::Utc::now().timestamp_micros().unsigned_abs(),
                ..Sessions::default()
            })),
            reports: broadcast::channel(64).0,
        }
    }
}

// Releasing a request, including a dropped probe, must release its client slot.
struct Permit {
    sessions: Arc<Mutex<Sessions>>,
    identity: ClientIdentity,
    cancel: watch::Receiver<bool>,
}

impl Drop for Permit {
    fn drop(&mut self) {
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

    fn reserve(&self, identity: ClientIdentity) -> Result<(u64, Permit), ApiError> {
        let mut sessions = self.sessions();
        if sessions.active.contains_key(&identity) || sessions.active.len() >= 32 {
            return Err(conflict(
                identity.pid,
                "travel_busy",
                "A trip or probe is already active or all travel slots are busy",
            ));
        }
        let (tx, cancel) = watch::channel(false);
        sessions.active.insert(identity, tx);
        sessions.next += 1;
        Ok((
            sessions.next,
            Permit {
                sessions: self.sessions.clone(),
                identity,
                cancel,
            },
        ))
    }

    pub(super) fn cancel(&self, identity: ClientIdentity) {
        if let Some(stop) = self.sessions().active.get(&identity) {
            stop.send_replace(true);
        }
    }

    fn publish(&self, identity: ClientIdentity, snapshot: &ClientSnapshot, notice: Notice) {
        let report = Report {
            identity,
            observation: EventObservation::from_snapshot(identity.pid, identity, snapshot),
            notice,
        };
        let mut sessions = self.sessions();
        if sessions.recent.len() == 64 {
            sessions.recent.pop_front();
        }
        sessions.recent.push_back(report.clone());
        let _ = self.reports.send(report);
    }

    pub(super) fn subscribe(
        &self,
        matches: impl Fn(&Report) -> bool,
    ) -> (Option<Report>, broadcast::Receiver<Report>) {
        let sessions = self.sessions();
        let recent = sessions.recent.iter().rev().find(|r| matches(r)).cloned();
        (recent, self.reports.subscribe())
    }
}

pub(super) async fn exits(server: &Server, args: GetMapExits) -> Result<Exits, ApiError> {
    let (identity, snapshot) = snapshot::resolve(&server.state, &args.client)?;
    let map_id = match args.map_id {
        Some(id) => u32::from(id),
        None => position(identity.pid, &snapshot)?.map_id,
    };
    let mut exits = server.travel.store.access(identity.pid, None).await?;
    exits.retain(|e| e.exit.map_id == map_id);
    Ok(Exits { map_id, exits })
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
    let (id, mut permit) = travel.reserve(identity)?;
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
            let arrival = tokio::select! {
                biased;
                () = server.shutdown.clone().cancelled() => return Err(wait::stream_error(pid)),
                () = context.ct.cancelled() => return Err(wait::stream_error(pid)),
                _ = permit.cancel.changed() => return Err(conflict(pid,"travel_cancelled","Probe cancelled")),
                result = walk::cross(server, identity, &initial, here, exit, delayed, None) => result?,
            };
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
            travel.store.access(pid, Some(gateway)).await?;
            travel.sessions().pending.remove(&identity);
            travel.publish(
                identity,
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
    let map_id = target.map_id.into();
    let destination = match (target.x, target.y) {
        (None, None) => None,
        (Some(x), Some(y)) => Some(Destination {
            x: x.into(),
            y: y.into(),
        }),
        _ => return Err(invalid(pid, "Supply x and y together")),
    };
    if let Some(tile) = destination
        && start.map_id == map_id
    {
        movement::validate_destination(pid, &initial, tile)?;
    }
    let gateways = if start.map_id == map_id {
        Vec::new()
    } else {
        let exits = server.travel.store.access(pid, None).await?;
        graph::route(pid, start.map_id, map_id, &exits)?
    };
    Ok((
        identity,
        initial,
        Plan {
            start,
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
    let (travel_id, mut permit) = server.travel.reserve(identity)?;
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
        // Release the client before a waiter can start its next trip.
        drop(permit);
        if let Ok(latest) = current(&server.state, identity) {
            server.travel.publish(identity, &latest, notice);
        }
    });
    Ok(Started { travel_id, plan })
}
