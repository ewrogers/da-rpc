//! Local exact routes and passive recording of consecutive position updates.
use super::{
    ApiError, ClientIdentity, ClientSnapshot, Destination, EventObservation, Notice, Position,
    Report, Server, StatusCode, commands, conflict, current, invalid, position, prior_character,
    snapshot, storage::Document, wait, waypoint::valid_name,
};
use crate::{commands::SnapshotFreshness, stream::PublishedEvent};
use darpc_model::{
    ActionSource, ActionUpdate, MovementStopReason, MovementUpdate, SequenceNumber, StateUpdate,
};
use darpc_protocol::MAX_WALK_ROUTE_TILES;
use rmcp::schemars;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, num::NonZeroU64, sync::Arc, time::Duration};
use tokio::sync::{broadcast, oneshot};

#[derive(Deserialize, schemars::JsonSchema)]
#[schemars(extend("unevaluatedProperties" = false))]
pub(in crate::api::mcp) struct Record {
    client: String,
    #[serde(flatten)]
    action: Action,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    Start {},
    Stop { recording_id: NonZeroU64 },
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(extend("oneOf" = [{"required":["recording_id"]},{"required":["map_id","tiles"]}]))]
pub(in crate::api::mcp) struct Save {
    client: String,
    name: String,
    recording_id: Option<NonZeroU64>,
    map_id: Option<u16>,
    #[schemars(length(min=2,max=MAX_WALK_ROUTE_TILES))]
    tiles: Option<Vec<Destination>>,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(in crate::api::mcp) struct Query {
    client: String,
    name: Option<String>,
    map_id: Option<u16>,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(in crate::api::mcp) struct Delete {
    client: String,
    name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Saved {
    name: String,
    pub(super) map_id: u32,
    pub(super) tiles: Vec<Destination>,
}

fn valid_path(map_id: u32, tiles: &[Destination]) -> bool {
    let mut seen = BTreeSet::new();
    (2..=MAX_WALK_ROUTE_TILES).contains(&tiles.len())
        && tiles.iter().all(|t| {
            Position {
                map_id,
                x: t.x,
                y: t.y,
            }
            .valid()
                && seen.insert((t.x, t.y))
        })
        && tiles
            .windows(2)
            .all(|w| w[0].x.abs_diff(w[1].x) + w[0].y.abs_diff(w[1].y) == 1)
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Library {
    routes: Vec<Saved>,
}

impl Document for Library {
    const FILE: &'static str = "routes.json";
    const ERROR: &'static str = "route_store_unavailable";
    fn valid(&self) -> bool {
        let mut names = BTreeSet::new();
        self.routes.len() <= 128
            && self.routes.iter().all(|r| {
                valid_name(&r.name)
                    && names.insert(r.name.to_ascii_lowercase())
                    && valid_path(r.map_id, &r.tiles)
            })
    }
}

fn check_name(pid: u32, name: &str) -> Result<(), ApiError> {
    if !valid_name(name) {
        return Err(invalid(
            pid,
            "Use 1-64 UTF-8 bytes without control characters or surrounding whitespace",
        ));
    }
    Ok(())
}
fn missing(pid: u32) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        "route_not_found",
        "No saved route with this name",
        Some(pid),
    )
}

pub(super) async fn resolve(server: &Server, pid: u32, name: &str) -> Result<Saved, ApiError> {
    check_name(pid, name)?;
    server
        .travel
        .routes
        .read(pid)
        .await?
        .routes
        .into_iter()
        .find(|r| r.name.eq_ignore_ascii_case(name))
        .ok_or_else(|| missing(pid))
}

#[derive(Serialize)]
pub(in crate::api::mcp) struct Listing {
    routes: Vec<Entry>,
}
#[derive(Serialize)]
struct Entry {
    name: String,
    map_id: u32,
    steps: usize,
    start: Destination,
    end: Destination,
    #[serde(skip_serializing_if = "Option::is_none")]
    tiles: Option<Vec<Destination>>,
}
pub(in crate::api::mcp) async fn list(server: &Server, q: Query) -> Result<Listing, ApiError> {
    let (id, _) = snapshot::resolve(&server.state, &q.client)?;
    let detail = q.name.is_some();
    let saved = if let Some(name) = q.name {
        vec![resolve(server, id.pid, &name).await?]
    } else {
        server.travel.routes.read(id.pid).await?.routes
    };
    let routes = saved
        .into_iter()
        .filter(|r| q.map_id.is_none_or(|m| u32::from(m) == r.map_id))
        .map(|r| Entry {
            name: r.name,
            map_id: r.map_id,
            steps: r.tiles.len() - 1,
            start: r.tiles[0],
            end: r.tiles[r.tiles.len() - 1],
            tiles: detail.then_some(r.tiles),
        })
        .collect();
    Ok(Listing { routes })
}

#[derive(Clone, Debug, Serialize)]
pub(in crate::api::mcp) struct Change {
    pub(in crate::api::mcp) change_id: u64,
    pub(in crate::api::mcp) name: String,
    pub(in crate::api::mcp) action: &'static str,
    map_id: u32,
    steps: usize,
}

fn publish(server: &Server, id: ClientIdentity, s: &ClientSnapshot, notice: Notice) {
    let report = Report {
        identity: id,
        observation: EventObservation::from_snapshot(id.pid, id, s),
        notice,
    };
    let mut sessions = server.travel.sessions();
    sessions.route_events.push_back(report.clone());
    if sessions.route_events.len() > 256 {
        sessions.route_events.pop_front();
    }
    let _ = server.travel.reports.send(report);
}

fn changed(
    server: &Server,
    id: ClientIdentity,
    s: &ClientSnapshot,
    saved: Saved,
    action: &'static str,
) -> Change {
    let change = Change {
        change_id: next_id(server),
        name: saved.name,
        action,
        map_id: saved.map_id,
        steps: saved.tiles.len() - 1,
    };
    publish(server, id, s, Notice::Route(change.clone()));
    change
}
fn next_id(server: &Server) -> u64 {
    let mut sessions = server.travel.sessions();
    sessions.next += 1;
    sessions.next
}

pub(in crate::api::mcp) async fn save(server: &Server, q: Save) -> Result<Change, ApiError> {
    let (id, s) = snapshot::resolve(&server.state, &q.client)?;
    let pid = id.pid;
    check_name(pid, &q.name)?;
    let (map_id, tiles) = match (q.recording_id, q.map_id, q.tiles) {
        (Some(n), None, None) => server
            .travel
            .sessions()
            .route_events
            .iter()
            .rev()
            .find_map(|r| match &r.notice {
                Notice::Recording(rec)
                    if r.identity == id
                        && rec.recording_id == n.get()
                        && rec.state == "stopped" =>
                {
                    Some((rec.map_id, rec.tiles.clone()))
                }
                _ => None,
            })
            .ok_or_else(|| {
                conflict(
                    pid,
                    "recording_unavailable",
                    "A completed recording from this client is required",
                )
            })?,
        (None, Some(map), Some(tiles)) => {
            let here = position(pid, &s)?;
            if here.map_id != u32::from(map) {
                return Err(invalid(pid, "Explicit tiles must be on the current map"));
            }
            for tile in &tiles {
                super::movement::validate_destination(pid, &s, *tile)?;
            }
            (here.map_id, tiles)
        }
        _ => return Err(invalid(pid, "Supply recording_id or both map_id and tiles")),
    };
    if !valid_path(map_id, &tiles) {
        return Err(invalid(pid, "Use 2-256 unique tiles with cardinal steps"));
    }
    let saved = server
        .travel
        .routes
        .update(pid, move |library| {
            if let Some(old) = library
                .routes
                .iter()
                .find(|r| r.name.eq_ignore_ascii_case(&q.name))
            {
                if old.map_id == map_id && old.tiles == tiles {
                    return Ok(old.clone());
                }
                return Err(conflict(
                    pid,
                    "route_conflict",
                    "This name already identifies another path",
                ));
            }
            if library.routes.len() >= 128 {
                return Err(conflict(pid, "route_limit", "The route library is full"));
            }
            let route = Saved {
                name: q.name,
                map_id,
                tiles,
            };
            library.routes.push(route.clone());
            Ok(route)
        })
        .await?;
    Ok(changed(server, id, &s, saved, "saved"))
}

pub(in crate::api::mcp) async fn delete(server: &Server, q: Delete) -> Result<Change, ApiError> {
    let (id, s) = snapshot::resolve(&server.state, &q.client)?;
    check_name(id.pid, &q.name)?;
    let removed = server
        .travel
        .routes
        .update(id.pid, move |library| {
            let i = library
                .routes
                .iter()
                .position(|r| r.name.eq_ignore_ascii_case(&q.name))
                .ok_or_else(|| missing(id.pid))?;
            Ok(library.routes.remove(i))
        })
        .await?;
    Ok(changed(server, id, &s, removed, "deleted"))
}

#[derive(Clone, Debug, Serialize)]
pub(in crate::api::mcp) struct Recording {
    pub(in crate::api::mcp) recording_id: u64,
    pub(in crate::api::mcp) state: &'static str,
    map_id: u32,
    tiles: Vec<Destination>,
    reason: Option<&'static str>,
}

pub(super) struct Recorder {
    id: u64,
    stop: Option<oneshot::Sender<Arc<ClientSnapshot>>>,
}

struct Cursor {
    sequence: u32,
    // The walking flag may clear one observation before the last tile commits.
    pending: Option<(ActionSource, Destination)>,
}

impl Recording {
    fn append(&mut self, t: Destination) -> Result<(), &'static str> {
        let Some(old) = self.tiles.last() else {
            return Err("position_unavailable");
        };
        if *old == t {
            return Ok(());
        }
        if old.x.abs_diff(t.x).saturating_add(old.y.abs_diff(t.y)) != 1 {
            return Err("position_jump");
        }
        if self.tiles.contains(&t) {
            return Err("repeated_tile");
        }
        if self.tiles.len() >= MAX_WALK_ROUTE_TILES {
            return Err("route_limit");
        }
        self.tiles.push(t);
        Ok(())
    }

    fn observe(
        &mut self,
        pid: u32,
        initial: &ClientSnapshot,
        cursor: &mut Cursor,
        event: PublishedEvent,
    ) -> Result<(), &'static str> {
        match event {
            PublishedEvent::State { event, .. } => {
                if SequenceNumber::new(cursor.sequence).next().get() != event.sequence {
                    return Err("event_gap");
                }
                cursor.sequence = event.sequence;
                match event.update {
                    StateUpdate::Location(loc) => {
                        if loc.map.is_some() {
                            return Err("map_changed");
                        }
                        let tile = Destination { x: loc.x, y: loc.y };
                        if super::movement::validate_destination(pid, initial, tile).is_err() {
                            return Err("invalid_tile");
                        }
                        cursor.pending = None;
                        self.append(tile)
                    }
                    StateUpdate::Movement(MovementUpdate::Stopped {
                        reason: MovementStopReason::PositionCorrected,
                        ..
                    }) => Err("position_corrected"),
                    StateUpdate::Movement(MovementUpdate::Started {
                        source,
                        current,
                        destination,
                    }) => {
                        self.append(Destination {
                            x: current.x,
                            y: current.y,
                        })?;
                        cursor.pending =
                            destination.map(|t| (source, Destination { x: t.x, y: t.y }));
                        Ok(())
                    }
                    StateUpdate::Movement(MovementUpdate::Stopped {
                        current, reason, ..
                    }) => {
                        let tile = Destination {
                            x: current.x,
                            y: current.y,
                        };
                        self.append(tile)?;
                        if reason != MovementStopReason::Completed
                            || cursor.pending.is_some_and(|(_, t)| t == tile)
                        {
                            cursor.pending = None;
                        }
                        Ok(())
                    }
                    StateUpdate::Action(ActionUpdate::Resync { .. })
                    | StateUpdate::Lifecycle(_) => Err("observation_interrupted"),
                    _ => Ok(()),
                }
            }
            PublishedEvent::Snapshot {
                previous, current, ..
            } => self.redraw(initial, cursor, &previous, &current),
            _ => Err("observation_interrupted"),
        }
    }

    // A snapshot supersedes queued events. Only rebase a linked observation
    // of the same walk, never interpolate the tiles between two positions.
    fn redraw(
        &mut self,
        initial: &ClientSnapshot,
        cursor: &mut Cursor,
        previous: &ClientSnapshot,
        current: &ClientSnapshot,
    ) -> Result<(), &'static str> {
        self.verify(initial, cursor.sequence, previous)?;
        let here = Position::read(current).ok_or("position_unavailable")?;
        if here.map_id != self.map_id {
            return Err("map_changed");
        }
        let before = prior_character(Some(previous), current).ok_or("client_changed")?;
        let after = current.character.as_ref().ok_or("client_changed")?;
        let moved = self.tiles.last() != Some(&here.tile());
        if !moved && current.event_sequence == cursor.sequence {
            return Ok(());
        }
        let route = current.planned_route.as_ref().ok_or(if moved {
            "unobserved_movement"
        } else {
            "route_unavailable"
        })?;
        let source = route.source;
        if source == ActionSource::Unknown
            || before.inventory != after.inventory
            || after.is_casting
            || after.is_action_restricted
            || current.active_field_map.is_some()
            || current.dialog.is_some()
            || after
                .movement_source
                .is_some_and(|s| s != source && s != ActionSource::Unknown)
        {
            return Err("walk_changed");
        }
        let active = before.is_walking && before.movement_source == Some(source);
        let pending = cursor
            .pending
            .is_some_and(|(owner, target)| owner == source && (!moved || target == here.tile()));
        if !active && !pending {
            return Err(if moved {
                "unobserved_movement"
            } else {
                "walk_unconfirmed"
            });
        }
        if moved {
            self.append(here.tile())?;
            cursor.pending = None;
        }
        cursor.sequence = current.event_sequence;
        Ok(())
    }

    fn verify(
        &self,
        initial: &ClientSnapshot,
        sequence: u32,
        s: &ClientSnapshot,
    ) -> Result<(), &'static str> {
        let p = Position::read(s).ok_or("position_unavailable")?;
        if p.map_id != self.map_id {
            return Err("map_changed");
        }
        if prior_character(Some(initial), s).is_none() {
            return Err("client_changed");
        }
        if s.event_sequence != sequence {
            return Err("event_gap");
        }
        if self.tiles.last() != Some(&p.tile()) {
            return Err("unobserved_movement");
        }
        Ok(())
    }
}

async fn capture(
    id: ClientIdentity,
    initial: &ClientSnapshot,
    rec: &mut Recording,
    mut events: broadcast::Receiver<PublishedEvent>,
    mut stop: oneshot::Receiver<Arc<ClientSnapshot>>,
) -> Result<(), &'static str> {
    let mut cursor = Cursor {
        sequence: initial.event_sequence,
        pending: None,
    };
    loop {
        tokio::select! {
            // Consume queued steps before comparing the caller's final fresh read.
            biased;
            event = wait::next_update(&mut events, id, cursor.sequence) => {
                rec.observe(id.pid, initial, &mut cursor, event.map_err(|_| "observation_interrupted")?)?;
            }
            end = &mut stop => {
                let last = end.map_err(|_| "observation_interrupted")?;
                return rec.verify(initial, cursor.sequence, &last);
            }
        }
    }
}

pub(in crate::api::mcp) async fn record(server: &Server, q: Record) -> Result<Recording, ApiError> {
    let (id, s) = snapshot::resolve(&server.state, &q.client)?;
    let pid = id.pid;
    let here = position(pid, &s)?;
    if s.character
        .as_ref()
        .is_none_or(|c| c.id.is_none() || c.is_walking)
    {
        return Err(conflict(
            pid,
            "recording_busy",
            "Stand still with a known character before starting or stopping",
        ));
    }
    if let Action::Stop { recording_id } = q.action {
        let mut reports = server.travel.reports.subscribe();
        let n = recording_id.get();
        let unavailable = || conflict(pid, "recording_unavailable", "No matching active recording");
        if !server
            .travel
            .sessions()
            .recorders
            .get(&id)
            .is_some_and(|r| r.id == n)
        {
            return Err(unavailable());
        }
        let fresh = commands::snapshot_for(&server.state, id, SnapshotFreshness::Fresh).await?;
        if fresh.character.as_ref().is_some_and(|c| c.is_walking) {
            return Err(conflict(
                pid,
                "recording_busy",
                "Stop walking before ending the recording",
            ));
        }
        // The fresh read can itself publish a discontinuity and end the recorder.
        let tx = server
            .travel
            .sessions()
            .recorders
            .get_mut(&id)
            .filter(|r| r.id == n)
            .and_then(|r| r.stop.take());
        if let Some(tx) = tx {
            let _ = tx.send(Arc::from(fresh));
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        loop {
            let report = tokio::time::timeout_at(deadline, reports.recv())
                .await
                .map_err(|_| wait::stream_error(pid))?
                .map_err(|_| wait::stream_error(pid))?;
            if let Notice::Recording(rec) = report.notice
                && rec.recording_id == n
                && rec.state != "started"
            {
                return Ok(rec);
            }
        }
    }
    let events = server.state.subscribe();
    let latest = current(&server.state, id)?;
    if prior_character(Some(&s), &latest).is_none()
        || Position::read(&latest) != Some(here)
        || latest.character.as_ref().is_some_and(|c| c.is_walking)
    {
        return Err(conflict(
            pid,
            "travel_state_changed",
            "Position changed before recording",
        ));
    }
    let s = latest;
    let n = next_id(server);
    let (tx, rx) = oneshot::channel();
    {
        let mut sessions = server.travel.sessions();
        if sessions.recorders.len() >= 32 || sessions.recorders.contains_key(&id) {
            return Err(conflict(
                pid,
                "recording_busy",
                "A recorder is already active or all slots are full",
            ));
        }
        sessions.recorders.insert(
            id,
            Recorder {
                id: n,
                stop: Some(tx),
            },
        );
    }
    let mut rec = Recording {
        recording_id: n,
        state: "started",
        map_id: here.map_id,
        tiles: vec![here.tile()],
        reason: None,
    };
    publish(server, id, &s, Notice::Recording(rec.clone()));
    let result = rec.clone();
    let server = server.clone();
    tokio::spawn(async move {
        let outcome = tokio::select! {
            () = server.shutdown.clone().cancelled() => return,
            () = tokio::time::sleep(Duration::from_secs(1800)) => Err("recording_timeout"),
            outcome = capture(id, &s, &mut rec, events, rx) => outcome,
        };
        rec.reason = outcome.err();
        rec.state = if rec.reason.is_some() {
            "interrupted"
        } else {
            "stopped"
        };
        let last = current(&server.state, id).unwrap_or(s);
        server.travel.sessions().recorders.remove(&id);
        publish(&server, id, &last, Notice::Recording(rec));
    });
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::super::storage::Store;
    use super::*;

    #[tokio::test]
    async fn persisted_routes_reopen_and_invalid_documents_are_preserved() {
        let root = std::env::temp_dir().join(format!(
            "darpc-routes-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_micros()
        ));
        let path = root.join(Library::FILE);
        let store = Store::<Library>::at(path.clone());
        let saved = Saved {
            name: "North".into(),
            map_id: 7,
            tiles: vec![Destination { x: 2, y: 3 }, Destination { x: 2, y: 2 }],
        };
        let route = saved.clone();
        store
            .update(1, move |doc| {
                doc.routes.push(route);
                Ok(())
            })
            .await
            .unwrap();
        let reopened = Store::<Library>::at(path.clone());
        assert_eq!(reopened.read(1).await.unwrap().routes, vec![saved.clone()]);
        let duplicate = Saved {
            name: "north".into(),
            ..saved.clone()
        };
        let invalid = serde_json::to_vec(&Library {
            routes: vec![saved, duplicate],
        })
        .unwrap();
        std::fs::write(&path, &invalid).unwrap();
        assert!(
            store
                .update(1, |doc| {
                    doc.routes.clear();
                    Ok(())
                })
                .await
                .is_err()
        );
        assert_eq!(std::fs::read(&path).unwrap(), invalid);
        std::fs::remove_dir_all(root).unwrap();
    }
}
