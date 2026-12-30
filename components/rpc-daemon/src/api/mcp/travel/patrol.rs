//! Single-map patrols share the movement permit and verified exact steps.
use super::{
    ApiError, ClientIdentity, ClientSnapshot, Destination, EventObservation, Notice, Position,
    Report, Server, conflict, current, invalid, position, prior_character, snapshot, terrain, wait,
    walk, waypoint,
};
use rmcp::schemars;
use serde::{Deserialize, Serialize};
use std::{num::NonZeroU64, sync::Arc, time::Duration};
use tokio::{
    sync::watch,
    time::{Instant, sleep, timeout},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Mode {
    #[default]
    Once,
    Loop,
    Reverse,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(inline, extend("oneOf" = [{"required":["tile"]},{"required":["waypoint"]}]))]
struct Stop {
    tile: Option<Destination>,
    waypoint: Option<String>,
    #[serde(default)]
    #[schemars(range(max = 60000))]
    dwell_ms: u32,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(extend("oneOf" = [{"required":["route"]},{"required":["stops"]}]))]
pub(in crate::api::mcp) struct Route {
    /// Use a saved route by name instead of stops. Each saved tile becomes a stop.
    route: Option<String>,
    client: String,
    /// Each stop has either tile {x,y} or waypoint, and optional dwell_ms.
    #[schemars(length(min = 1, max = 32))]
    stops: Option<Vec<Stop>>,
    /// Defaults to once. Reverse counts a round trip as one lap.
    #[serde(default)]
    mode: Mode,
    /// Loop and reverse continue until cancelled unless limited.
    max_laps: Option<NonZeroU64>,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(in crate::api::mcp) struct Query {
    client: String,
    patrol_id: Option<NonZeroU64>,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(in crate::api::mcp) struct Pause {
    client: String,
    patrol_id: NonZeroU64,
    paused: bool,
}

#[derive(Clone, Debug, Serialize)]
pub(in crate::api::mcp) struct Status {
    pub(in crate::api::mcp) patrol_id: u64,
    pub(in crate::api::mcp) state: &'static str,
    pub(in crate::api::mcp) waypoint_index: usize,
    pub(in crate::api::mcp) lap: u64,
    completed_laps: u64,
    target: Position,
    stop_count: usize,
    mode: Mode,
    max_laps: Option<u64>,
    reason: Option<String>,
}
impl Status {
    pub(in crate::api::mcp) fn terminal(&self) -> bool {
        matches!(self.state, "completed" | "blocked" | "stopped")
    }
}

pub(super) struct Control {
    status: Status,
    pause: watch::Sender<bool>,
}

pub(super) fn paused(server: &Server, id: ClientIdentity) -> bool {
    server
        .travel
        .sessions()
        .active
        .get(&id)
        .and_then(|a| a.patrol.as_ref())
        .is_none_or(|c| *c.pause.borrow())
}

#[derive(Serialize)]
pub(in crate::api::mcp) struct Response {
    patrol: Option<Status>,
}

pub(in crate::api::mcp) fn status(server: &Server, q: Query) -> Result<Response, ApiError> {
    let (id, _) = snapshot::resolve(&server.state, &q.client)?;
    let sessions = server.travel.sessions();
    let wanted = |s: &Status| q.patrol_id.is_none_or(|n| n.get() == s.patrol_id);
    let patrol = sessions
        .active
        .get(&id)
        .and_then(|a| a.patrol.as_ref())
        .map(|c| &c.status)
        .filter(|s| wanted(s))
        .or_else(|| {
            sessions.patrols.iter().rev().find_map(|r| match &r.notice {
                Notice::Patrol(s) if r.identity == id && s.terminal() && wanted(s) => Some(s),
                _ => None,
            })
        })
        .cloned();
    Ok(Response { patrol })
}

pub(in crate::api::mcp) fn pause(server: &Server, q: Pause) -> Result<Response, ApiError> {
    let (id, _) = snapshot::resolve(&server.state, &q.client)?;
    let sessions = server.travel.sessions();
    let c = sessions
        .active
        .get(&id)
        .and_then(|a| a.patrol.as_ref())
        .filter(|c| c.status.patrol_id == q.patrol_id.get())
        .ok_or_else(|| conflict(id.pid, "patrol_not_active", "No matching active patrol"))?;
    c.pause.send_if_modified(|p| {
        let changed = *p != q.paused;
        *p = q.paused;
        changed
    });
    Ok(Response {
        patrol: Some(c.status.clone()),
    })
}

#[derive(Serialize)]
struct Visit {
    waypoint_index: usize,
    target: Position,
    dwell_ms: u32,
}
#[derive(Serialize)]
pub(in crate::api::mcp) struct Plan {
    mode: Mode,
    max_laps: Option<u64>,
    visits: Vec<Visit>,
    legs: Vec<terrain::Plan>,
}

async fn prepare(
    server: &Server,
    q: Route,
    id: ClientIdentity,
    s: &ClientSnapshot,
) -> Result<Plan, ApiError> {
    let pid = id.pid;
    let here = position(pid, s)?;
    let stops = match (q.route, q.stops) {
        (Some(name), None) => {
            let saved = super::routes::resolve(server, pid, &name).await?;
            if saved.map_id != here.map_id {
                return Err(invalid(pid, "Saved route belongs to another map"));
            }
            saved
                .tiles
                .into_iter()
                .map(|tile| Stop {
                    tile: Some(tile),
                    waypoint: None,
                    dwell_ms: 0,
                })
                .collect()
        }
        (None, Some(stops)) if (1..=32).contains(&stops.len()) => stops,
        _ => return Err(invalid(pid, "Supply a saved route or 1-32 stops")),
    };
    let n = stops.len();
    let mut limit = q.max_laps.map(NonZeroU64::get);
    if (q.mode != Mode::Once && n < 2) || (q.mode == Mode::Once && limit.is_some_and(|l| l > 1)) {
        return Err(invalid(
            pid,
            "Use at least two stops for repeat modes and one lap for once",
        ));
    }
    if q.mode == Mode::Once {
        limit = Some(1);
    }
    let mut visits = Vec::new();
    let map = s
        .character
        .as_ref()
        .and_then(|c| c.location.as_ref())
        .ok_or_else(|| invalid(pid, "Missing map"))?;
    for (i, stop) in stops.into_iter().enumerate() {
        let target = match (stop.tile, stop.waypoint) {
            (Some(t), None) => Position {
                map_id: here.map_id,
                x: t.x,
                y: t.y,
            },
            (None, Some(name)) => waypoint::resolve(server, pid, &name).await?.position,
            _ => {
                return Err(invalid(
                    pid,
                    "Specify exactly one tile or waypoint per stop",
                ));
            }
        };
        if target.map_id != here.map_id
            || !target.valid()
            || target.x >= map.width
            || target.y >= map.height
            || stop.dwell_ms > 60000
        {
            return Err(invalid(
                pid,
                "Stops must be on this map with dwell_ms at most 60000",
            ));
        }
        visits.push(Visit {
            waypoint_index: i + 1,
            target,
            dwell_ms: stop.dwell_ms,
        });
    }
    if q.mode != Mode::Once && visits.iter().all(|v| v.target == visits[0].target) {
        return Err(invalid(pid, "A repeating patrol needs distinct tiles"));
    }
    Ok(Plan {
        mode: q.mode,
        max_laps: limit,
        visits,
        legs: vec![],
    })
}

impl Plan {
    fn order(&self, lap: u64) -> Vec<usize> {
        let n = self.visits.len();
        let first = usize::from(self.mode == Mode::Reverse && lap > 1);
        let mut order: Vec<_> = (first..n).collect();
        if self.mode == Mode::Reverse {
            order.extend((0..n - 1).rev());
        }
        order
    }
}

pub(in crate::api::mcp) async fn plan(server: &Server, q: Route) -> Result<Plan, ApiError> {
    let (id, s) = snapshot::resolve(&server.state, &q.client)?;
    let mut plan = prepare(server, q, id, &s).await?;
    let grid = terrain::Terrain::load(server, id.pid, &s).await?;
    tokio::task::spawn_blocking(move || {
        let mut simulated = (*s).clone();
        let mut order = plan.order(1);
        if plan.mode == Mode::Loop && plan.max_laps != Some(1) {
            order.push(0);
        }
        for i in order {
            let t = plan.visits[i].target;
            plan.legs.push(grid.search(
                id.pid,
                &simulated,
                t.tile(),
                false,
                terrain::GoalMode::Exact,
            )?);
            let loc = simulated
                .character
                .as_mut()
                .and_then(|c| c.location.as_mut())
                .ok_or_else(|| invalid(id.pid, "Missing map"))?;
            loc.x = Some(t.x);
            loc.y = Some(t.y);
        }
        Ok(plan)
    })
    .await
    .map_err(|_| wait::stream_error(id.pid))?
}

fn publish(server: &Server, id: ClientIdentity, s: &ClientSnapshot, status: &Status, event: bool) {
    let mut sessions = server.travel.sessions();
    if status.terminal() {
        sessions.active.remove(&id);
    } else if let Some(control) = sessions.active.get_mut(&id).and_then(|a| a.patrol.as_mut()) {
        control.status = status.clone();
    }
    if event {
        let report = Report {
            identity: id,
            observation: EventObservation::from_snapshot(id.pid, id, s),
            notice: Notice::Patrol(status.clone()),
        };
        sessions.patrols.push_back(report.clone());
        if sessions.patrols.len() > 256 {
            sessions.patrols.pop_front();
        }
        let _ = server.travel.reports.send(report);
    }
}

pub(in crate::api::mcp) async fn start(server: &Server, q: Route) -> Result<Status, ApiError> {
    let (id, initial) = snapshot::resolve(&server.state, &q.client)?;
    let here = position(id.pid, &initial)?;
    walk::check(id.pid, &initial, &initial, here)?;
    if initial.character.as_ref().and_then(|c| c.id).is_none() {
        return Err(conflict(
            id.pid,
            "character_unavailable",
            "Patrolling requires a known character ID",
        ));
    }
    let plan = prepare(server, q, id, &initial).await?;
    let (_, mut changes) = server.state.subscribe_observations();
    walk::check(id.pid, &initial, current(&server.state, id)?.as_ref(), here)?;
    let (patrol_id, mut permit) = server.travel.reserve(id, None)?;
    let status = Status {
        patrol_id,
        state: "started",
        waypoint_index: 1,
        lap: 1,
        completed_laps: 0,
        target: plan.visits[0].target,
        stop_count: plan.visits.len(),
        mode: plan.mode,
        max_laps: plan.max_laps,
        reason: None,
    };
    let (tx, rx) = watch::channel(false);
    {
        let mut sessions = server.travel.sessions();
        sessions.pending.remove(&id);
        if let Some(a) = sessions.active.get_mut(&id) {
            a.patrol = Some(Control {
                status: status.clone(),
                pause: tx,
            });
        }
    }
    publish(server, id, &initial, &status, true);
    let mut job = Job {
        server: server.clone(),
        id,
        initial: initial.clone(),
        here,
        status: status.clone(),
        pause: rx,
    };
    let server = server.clone();
    tokio::spawn(async move {
        let monitor = async {
            while let Ok(reg) = changes.recv().await {
                let Ok(s) = wait::selected(&reg, id).and_then(snapshot::current) else {
                    break;
                };
                if prior_character(Some(&initial), s).is_none()
                    || Position::read(s).map(|p| p.map_id) != Some(here.map_id)
                {
                    return "map_changed";
                }
            }
            "wait_interrupted"
        };
        let result = tokio::select! {
            biased;
            () = server.shutdown.clone().cancelled() => return,
            _ = permit.cancel.changed() => Err("cancelled".to_owned()),
            reason = monitor => Err(reason.to_owned()),
            result = job.run(&plan) => result.map_err(|e| e.body.error.code),
        };
        job.status.state = match &result {
            Ok(()) => "completed",
            Err(e)
                if matches!(
                    e.as_str(),
                    "cancelled" | "map_changed" | "wait_interrupted" | "travel_state_changed"
                ) =>
            {
                "stopped"
            }
            Err(_) => "blocked",
        };
        job.status.reason = result.err();
        let last = current(&server.state, id).unwrap_or(initial);
        publish(&server, id, &last, &job.status, true);
        permit.released = true;
        drop(permit);
    });
    Ok(status)
}

struct Job {
    server: Server,
    id: ClientIdentity,
    initial: Arc<ClientSnapshot>,
    here: Position,
    status: Status,
    pause: watch::Receiver<bool>,
}

impl Job {
    fn update(&mut self, state: &'static str, event: bool) -> Result<(), ApiError> {
        let s = current(&self.server.state, self.id)?;
        walk::check(self.id.pid, &self.initial, &s, self.here)?;
        self.status.state = state;
        publish(&self.server, self.id, &s, &self.status, event);
        Ok(())
    }

    async fn delay(&mut self, mut remaining: Duration) -> Result<(), ApiError> {
        let state = self.status.state;
        loop {
            if *self.pause.borrow_and_update() {
                self.update("paused", true)?;
                self.pause
                    .wait_for(|p| !*p)
                    .await
                    .map_err(|_| wait::stream_error(self.id.pid))?;
                self.update(state, false)?;
            }
            if remaining.is_zero() {
                return Ok(());
            }
            let start = Instant::now();
            tokio::select! {
                () = sleep(remaining) => return Ok(()),
                _ = self.pause.changed() => remaining = remaining.saturating_sub(start.elapsed()),
            }
        }
    }

    async fn run(&mut self, plan: &Plan) -> Result<(), ApiError> {
        loop {
            for i in plan.order(self.status.lap) {
                let visit = &plan.visits[i];
                self.status.waypoint_index = visit.waypoint_index;
                self.status.target = visit.target;
                self.delay(Duration::ZERO).await?;
                let mut retries = 0;
                loop {
                    self.update("walking", false)?;
                    match self.step().await {
                        Ok(None) => break,
                        Ok(Some(next)) => {
                            self.here = next;
                            retries = 0;
                        }
                        Err(e) if e.body.error.code == "patrol_paused" => {}
                        Err(e)
                            if matches!(
                                e.body.error.code.as_str(),
                                "no_walk_route" | "patrol_tile_busy"
                            ) && retries < 3 =>
                        {
                            retries += 1;
                            self.update("replanning", false)?;
                        }
                        Err(e) => return Err(e),
                    }
                    self.delay(Duration::from_millis(200)).await?;
                }
                self.update("waypoint_reached", true)?;
                if visit.dwell_ms > 0 {
                    self.update("dwelling", false)?;
                    self.delay(Duration::from_millis(visit.dwell_ms.into()))
                        .await?;
                }
            }
            self.status.completed_laps = self.status.lap;
            self.update("lap_completed", true)?;
            if plan.max_laps == Some(self.status.lap) {
                return Ok(());
            }
            self.status.lap += 1;
        }
    }

    async fn step(&self) -> Result<Option<Position>, ApiError> {
        let id = self.id;
        let s = current(&self.server.state, id)?;
        walk::check(id.pid, &self.initial, &s, self.here)?;
        let grid = terrain::Terrain::load(&self.server, id.pid, &s).await?;
        let goal = self.status.target;
        let route = tokio::task::spawn_blocking(move || {
            grid.search(id.pid, &s, goal.tile(), false, terrain::GoalMode::Exact)
        })
        .await
        .map_err(|_| wait::stream_error(id.pid))??;
        let Some(t) = route.tiles.get(1) else {
            return Ok(None);
        };
        let next = Position {
            map_id: goal.map_id,
            x: t.x,
            y: t.y,
        };
        timeout(
            Duration::from_secs(5),
            walk::walk(
                &self.server,
                id,
                &self.initial,
                self.here,
                next,
                walk::LegKind::Patrol,
            ),
        )
        .await
        .map_err(|_| conflict(id.pid, "step_timeout", "Patrol step timed out"))??;
        Ok(Some(next))
    }
}
