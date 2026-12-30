//! Same-map following. Only one verified cardinal step is ever in flight.
use super::{
    ApiError, ClientIdentity, ClientSnapshot, Destination, EventObservation, Notice, Position,
    Report, Server, conflict, current, invalid, movement, position, prior_character, snapshot,
    terrain, wait, walk,
};
use crate::{
    api::mcp::{Detail, navigation, nearby::NearbyObject},
    state::{ObservationMetadata, WorldObjectKind},
};
use darpc_model::WorldObject;
use rmcp::schemars;
use serde::{Deserialize, Serialize};
use std::{
    num::{NonZeroU32, NonZeroU64},
    sync::Arc,
    time::Duration,
};

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(in crate::api::mcp) struct Find {
    client: String,
    #[schemars(length(min = 1, max = 4))]
    types: Option<Vec<WorldObjectKind>>,
    /// Exact, ASCII case-insensitive player or creature name. Ground items have no name.
    #[schemars(length(min = 1, max = 255))]
    name: Option<String>,
    max_distance: Option<u32>,
}

#[derive(Serialize)]
pub(in crate::api::mcp) struct Found {
    observation: ObservationMetadata,
    object: Option<NearbyObject>,
    distance: Option<u32>,
}

pub(in crate::api::mcp) fn find(server: &Server, q: Find) -> Result<Found, ApiError> {
    let (identity, s) = snapshot::resolve(&server.state, &q.client)?;
    let pid = identity.pid;
    let here = position(pid, &s)?;
    if q.types
        .as_ref()
        .is_some_and(|k| !(1..=4).contains(&k.len()))
        || q.name
            .as_ref()
            .is_some_and(|n| n.trim().is_empty() || n.len() > 255)
    {
        return Err(invalid(
            pid,
            "Supply one to four types and a nonblank name up to 255 bytes when filtering",
        ));
    }
    let own = s.character.as_ref().and_then(|c| c.id);
    let objects = s
        .objects
        .as_ref()
        .ok_or_else(|| conflict(pid, "objects_unavailable", "No current object list"))?;
    let best = objects
        .iter()
        .filter_map(|o| {
            if Some(o.id()) == own
                || q.types
                    .as_ref()
                    .is_some_and(|k| !k.contains(&WorldObjectKind::from(o)))
            {
                return None;
            }
            let name = match o {
                WorldObject::Player { name, .. } | WorldObject::Creature { name, .. } => {
                    name.as_deref()
                }
                WorldObject::Item { .. } => None,
            };
            if q.name
                .as_deref()
                .is_some_and(|n| !name.is_some_and(|v| v.eq_ignore_ascii_case(n)))
            {
                return None;
            }
            let (x, y) = o.position();
            if movement::validate_destination(pid, &s, Destination { x, y }).is_err() {
                return None;
            }
            let d = movement::tile_distance(here.x, here.y, x, y);
            q.max_distance.is_none_or(|m| d <= m).then_some((d, o))
        })
        .min_by_key(|(d, o)| (*d, o.id()));
    Ok(Found {
        observation: ObservationMetadata::from_model(pid, &s),
        object: best.map(|(_, o)| NearbyObject::project(o, Detail::Compact)),
        distance: best.map(|(d, _)| d),
    })
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(in crate::api::mcp) struct Approach {
    client: String,
    object_id: NonZeroU32,
    #[serde(default = "navigation::adjacent")]
    distance: u8,
}

#[derive(Serialize)]
pub(in crate::api::mcp) struct Preview {
    object_id: u32,
    target: Position,
    #[serde(flatten)]
    plan: terrain::Plan,
}

pub(super) fn target(pid: u32, s: &ClientSnapshot, id: u32) -> Result<Position, ApiError> {
    let here = position(pid, s)?;
    let (x, y) = s
        .objects
        .as_deref()
        .and_then(|objects| objects.iter().find(|o| o.id() == id))
        .map(WorldObject::position)
        .filter(|_| s.character.as_ref().and_then(|c| c.id) != Some(id))
        .ok_or_else(|| {
            conflict(
                pid,
                "follow_target_lost",
                "Expected a visible object other than yourself",
            )
        })?;
    movement::validate_destination(pid, s, Destination { x, y })?;
    Ok(Position {
        map_id: here.map_id,
        x,
        y,
    })
}

pub(in crate::api::mcp) async fn plan(
    server: &Server,
    q: Approach,
) -> Result<terrain::Reading<Preview>, ApiError> {
    terrain::read(server, &q.client, move |pid, grid, s| {
        let object_id = q.object_id.get();
        let target = target(pid, s, object_id)?;
        let plan = grid.search(
            pid,
            s,
            target.tile(),
            false,
            terrain::GoalMode::Range {
                min: 0,
                max: q.distance,
            },
        )?;
        Ok(Preview {
            object_id,
            target,
            plan,
        })
    })
    .await
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(in crate::api::mcp) struct Follow {
    client: String,
    object_id: NonZeroU32,
    #[serde(default = "navigation::adjacent")]
    min_distance: u8,
    /// Farthest allowed cardinal distance. Both bounds default to one.
    #[serde(default = "navigation::adjacent")]
    max_distance: u8,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(in crate::api::mcp) struct Query {
    client: String,
    follow_id: Option<NonZeroU64>,
}

#[derive(Clone, Debug, Serialize)]
pub(in crate::api::mcp) struct Status {
    pub(in crate::api::mcp) follow_id: u64,
    object_id: u32,
    min_distance: u8,
    max_distance: u8,
    target: Position,
    distance: u32,
    route: Vec<Destination>,
    state: &'static str,
    pub(in crate::api::mcp) reason: Option<String>,
}

impl Status {
    pub(in crate::api::mcp) fn blocked(&self) -> bool {
        matches!(
            self.reason.as_deref(),
            Some(
                "no_path"
                    | "no_walk_route"
                    | "walking_obstructed"
                    | "terrain_unavailable"
                    | "step_timeout"
                    | "walk_failed"
            )
        )
    }
}

#[derive(Serialize)]
pub(in crate::api::mcp) struct Response {
    follow: Option<Status>,
}

pub(in crate::api::mcp) fn status(server: &Server, q: Query) -> Result<Response, ApiError> {
    let (identity, _) = snapshot::resolve(&server.state, &q.client)?;
    let sessions = server.travel.sessions();
    let matches = |s: &Status| q.follow_id.is_none_or(|id| id.get() == s.follow_id);
    let active = sessions
        .active
        .get(&identity)
        .and_then(|a| a.follow.as_ref())
        .map(|(_, s)| s)
        .filter(|s| matches(s));
    let follow = active
        .or_else(|| {
            sessions.follows.iter().rev().find_map(|r| match &r.notice {
                Notice::Follow(s) if r.identity == identity && s.reason.is_some() && matches(s) => {
                    Some(s)
                }
                _ => None,
            })
        })
        .cloned();
    Ok(Response { follow })
}

fn report(identity: ClientIdentity, s: &ClientSnapshot, status: &Status) -> Report {
    Report {
        identity,
        observation: EventObservation::from_snapshot(identity.pid, identity, s),
        notice: Notice::Follow(status.clone()),
    }
}

pub(in crate::api::mcp) async fn start(server: &Server, q: Follow) -> Result<Status, ApiError> {
    let (registry, mut changes) = server.state.subscribe_observations();
    let client = crate::api::resolve_client(&registry, &q.client)?;
    let identity = snapshot::connected(client)?;
    let initial = Arc::clone(snapshot::current(client)?);
    drop(registry);
    let pid = identity.pid;
    if q.min_distance > q.max_distance {
        return Err(invalid(pid, "min_distance must not exceed max_distance"));
    }
    let here = position(pid, &initial)?;
    walk::check(pid, &initial, &initial, here)?;
    let object_id = q.object_id.get();
    let goal = target(pid, &initial, object_id)?;
    if initial.character.as_ref().and_then(|c| c.id).is_none() {
        return Err(conflict(
            pid,
            "character_unavailable",
            "Following requires a known character ID",
        ));
    }
    let (follow_id, mut permit) = server.travel.reserve(identity, None)?;
    let status = Status {
        follow_id,
        object_id,
        min_distance: q.min_distance,
        max_distance: q.max_distance,
        target: goal,
        distance: movement::tile_distance(here.x, here.y, goal.x, goal.y),
        state: "started",
        route: vec![],
        reason: None,
    };
    {
        let mut sessions = server.travel.sessions();
        sessions.pending.remove(&identity);
        let started = report(identity, &initial, &status);
        if let Some(a) = sessions.active.get_mut(&identity) {
            a.follow = Some((started.clone(), status.clone()));
        }
        let _ = server.travel.reports.send(started);
    }
    let server = server.clone();
    let mut job = status.clone();
    tokio::spawn(async move {
        let reason = tokio::select! {
            biased;
            ()=server.shutdown.clone().cancelled()=>return,
            _=permit.cancel.changed()=>"cancelled".to_owned(),
            result=monitor(&mut changes,identity,&initial,object_id)=>result.to_owned(),
            error=run(&server,identity,&initial,here,&mut job)=>error.body.error.code,
        };
        job.state = "stopped";
        job.reason = Some(reason);
        job.route.clear();
        let last = current(&server.state, identity).unwrap_or(initial);
        let stopped = report(identity, &last, &job);
        finish(&server, permit, stopped);
    });
    Ok(status)
}

fn finish(server: &Server, mut permit: super::Permit, stopped: Report) {
    let identity = permit.identity;
    let mut sessions = server.travel.sessions();
    if let Some((started, _)) = sessions.active.remove(&identity).and_then(|a| a.follow) {
        permit.released = true;
        sessions.follows.push_back(started);
        sessions.follows.push_back(stopped.clone());
        while sessions.follows.len() > 128 {
            sessions.follows.pop_front();
        }
        let _ = server.travel.reports.send(stopped);
    }
}

// Inspect every observation, including a disappearance followed by ID reuse while a step settles.
async fn monitor(
    changes: &mut tokio::sync::broadcast::Receiver<Arc<crate::registry::RegistrySnapshot>>,
    identity: ClientIdentity,
    initial: &ClientSnapshot,
    id: u32,
) -> &'static str {
    while let Ok(registry) = changes.recv().await {
        let Ok(client) = wait::selected(&registry, identity) else {
            break;
        };
        let Ok(s) = snapshot::current(client) else {
            break;
        };
        if prior_character(Some(initial), s).is_none()
            || Position::read(s).map(|p| p.map_id) != Position::read(initial).map(|p| p.map_id)
        {
            return "map_changed";
        }
        if target(identity.pid, s, id).is_err() {
            return "follow_target_lost";
        }
    }
    "wait_interrupted"
}

async fn run(
    server: &Server,
    identity: ClientIdentity,
    initial: &ClientSnapshot,
    mut here: Position,
    job: &mut Status,
) -> ApiError {
    loop {
        match advance(server, identity, initial, here, job).await {
            Ok(next) => here = next,
            Err(e) if e.body.error.code == "target_moved" => {}
            Err(e) => return e,
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

async fn advance(
    server: &Server,
    identity: ClientIdentity,
    initial: &ClientSnapshot,
    here: Position,
    job: &mut Status,
) -> Result<Position, ApiError> {
    let pid = identity.pid;
    let s = current(&server.state, identity)?;
    walk::check(pid, initial, &s, here)?;
    let goal = target(pid, &s, job.object_id)?;
    let previous_target = job.target;
    job.target = goal;
    job.distance = movement::tile_distance(here.x, here.y, goal.x, goal.y);
    let in_range =
        (u32::from(job.min_distance)..=u32::from(job.max_distance)).contains(&job.distance);
    job.route.clear();
    job.state = if in_range { "holding" } else { "walking" };
    if !in_range {
        let grid = terrain::Terrain::load(server, pid, &s).await?;
        let mode = terrain::GoalMode::Range {
            min: job.min_distance,
            max: job.max_distance,
        };
        job.route =
            tokio::task::spawn_blocking(move || grid.search(pid, &s, goal.tile(), false, mode))
                .await
                .map_err(|_| wait::stream_error(pid))??
                .tiles;
    }
    if let Some((_, status)) = server
        .travel
        .sessions()
        .active
        .get_mut(&identity)
        .and_then(|a| a.follow.as_mut())
    {
        *status = job.clone();
    }
    let Some(step) = job.route.get(1) else {
        return Ok(here);
    };
    let next = Position {
        map_id: here.map_id,
        x: step.x,
        y: step.y,
    };
    // The snapshot can report the destination while the actor still blocks
    // its old tile. Let that step settle before walk takes its fresh snapshot.
    if next == previous_target && goal != previous_target {
        tokio::time::sleep(Duration::from_millis(600)).await;
    }
    let kind = walk::LegKind::Follow {
        object_id: job.object_id,
        target: goal,
    };
    tokio::time::timeout(
        Duration::from_secs(5),
        walk::walk(server, identity, initial, here, next, kind),
    )
    .await
    .map_err(|_| conflict(pid, "step_timeout", "Follow step timed out"))??;
    Ok(next)
}
