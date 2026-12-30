//! Track the walk that was actually dispatched. A location change alone never verifies a gate.

use super::progress::{Milestone, Phase};
use super::{
    ApiError, ClientIdentity, ClientSnapshot, Plan, Position, Server, commands, conflict, current,
    movement, position, prior_character, wait,
};
use crate::{
    commands::{CommandFailure, SnapshotFreshness, WalkDestinationOptions, WalkOptions},
    stream::PublishedEvent,
};
use darpc_model::{
    ActionSource, ActionUpdate, MovementStopReason, MovementUpdate, SequenceNumber, StateUpdate,
    TilePosition,
};
use std::sync::Arc;
use tokio::time::{Duration, Instant, sleep, timeout, timeout_at};

const STEP_TIMEOUT: Duration = Duration::from_secs(5);
const DELAYED_TIMEOUT: Duration = Duration::from_secs(50);
const MAP_SETTLE: Duration = Duration::from_millis(750);

#[derive(PartialEq, Eq, Clone, Copy)]
pub(super) enum LegKind {
    Follow {
        object_id: u32,
        target: Position,
    },
    Approach {
        object_id: u32,
        target: Position,
    },
    Collect {
        object_id: u32,
        target: Position,
        allow_stacked: bool,
    },
    Patrol,
    Walk,
    Gateway {
        expected: Option<Position>,
    },
    DelayedGateway,
}

impl LegKind {
    fn crossing(self) -> bool {
        matches!(self, Self::Gateway { .. } | Self::DelayedGateway)
    }
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Evidence {
    None,
    Route,
    Started,
    OnExit,
}

pub(super) fn check(
    pid: u32,
    initial: &ClientSnapshot,
    snapshot: &ClientSnapshot,
    expected: Position,
) -> Result<(), ApiError> {
    if prior_character(Some(initial), snapshot).is_none()
        || Position::read(snapshot) != Some(expected)
    {
        return Err(conflict(
            pid,
            "travel_state_changed",
            "Character, map or position changed",
        ));
    }
    if snapshot
        .character
        .as_ref()
        .is_none_or(|c| c.is_walking || c.is_casting || c.is_action_restricted)
        || snapshot.dialog.is_some()
        || snapshot.active_field_map.is_some()
        || snapshot.active_bulletin.is_some()
        || snapshot.exchange.is_some()
        || !snapshot.message_dialogs.dialogs.is_empty()
    {
        return Err(conflict(
            pid,
            "travel_busy",
            "Stop walking or casting and close open interactions first",
        ));
    }
    Ok(())
}

pub(super) async fn execute(
    server: &Server,
    identity: ClientIdentity,
    initial: &ClientSnapshot,
    plan: Plan,
) -> Result<Position, ApiError> {
    let mut here = plan.start;
    for (index, gate) in plan.gateways.iter().enumerate() {
        if here != gate.approach {
            server.travel.phase(identity, Phase::ApproachingExit);
            walk(
                server,
                identity,
                initial,
                here,
                gate.approach,
                LegKind::Walk,
            )
            .await?;
        }
        server.travel.phase(identity, Phase::Crossing);
        let landing = cross(
            server,
            identity,
            initial,
            gate.approach,
            gate.exit,
            gate.delayed,
            Some(gate.arrival),
        )
        .await?;
        here = position(identity.pid, &landing)?;
        if here != gate.arrival {
            return Err(conflict(
                identity.pid,
                "unexpected_landing",
                "The gateway led to an unexpected map or tile",
            ));
        }
        server
            .travel
            .milestone(identity, &landing, Milestone::LegCompleted);
        // The map and landing update can precede the client enabling its
        // walker. Let the transition finish, then the next leg checks both
        // the retained and fresh position before submitting a single walk.
        if index + 1 < plan.gateways.len() || plan.final_walk().is_some() {
            sleep(MAP_SETTLE).await;
        }
    }
    if let Some(destination) = plan.final_walk() {
        server.travel.phase(identity, Phase::WalkingToDestination);
        let landing = walk(server, identity, initial, here, destination, LegKind::Walk).await?;
        here = destination;
        server
            .travel
            .milestone(identity, &landing, Milestone::LegCompleted);
    }
    let latest = current(&server.state, identity)?;
    check(identity.pid, initial, &latest, here)?;
    Ok(here)
}

pub(super) async fn cross(
    server: &Server,
    identity: ClientIdentity,
    initial: &ClientSnapshot,
    approach: Position,
    exit: Position,
    delayed: bool,
    expected: Option<Position>,
) -> Result<Arc<ClientSnapshot>, ApiError> {
    let (limit, kind) = if delayed {
        (DELAYED_TIMEOUT, LegKind::DelayedGateway)
    } else {
        (STEP_TIMEOUT, LegKind::Gateway { expected })
    };
    timeout(limit, walk(server, identity, initial, approach, exit, kind))
        .await
        .map_err(|_| gateway_timeout(identity.pid))?
}

fn gateway_timeout(pid: u32) -> ApiError {
    conflict(
        pid,
        "gateway_timeout",
        "No verified crossing before the gateway deadline",
    )
}

// The walking flag can clear just before the last position commits. A stock
// walk can even report an obstructed stop one tile early. Recheck the idle
// position without resubmitting movement. Never infer a crossing this way.
async fn settle_walk(
    server: &Server,
    identity: ClientIdentity,
    initial: &ClientSnapshot,
    target: Position,
) -> Result<Arc<ClientSnapshot>, ApiError> {
    let pid = identity.pid;
    let deadline = Instant::now() + Duration::from_millis(900);
    loop {
        let fresh =
            commands::snapshot_for(&server.state, identity, SnapshotFreshness::Fresh).await?;
        let observed = current(&server.state, identity)?;
        for snapshot in [&*fresh, &*observed] {
            let here = position(pid, snapshot)?;
            if prior_character(Some(initial), snapshot).is_none()
                || (here != target && !here.adjacent(target))
            {
                return Err(conflict(
                    pid,
                    "travel_state_changed",
                    "Position changed during the final step",
                ));
            }
        }
        if Position::read(&fresh) == Some(target) && Position::read(&observed) == Some(target) {
            check(pid, initial, &fresh, target)?;
            check(pid, initial, &observed, target)?;
            return Ok(observed);
        }
        if Instant::now() >= deadline {
            return Err(conflict(
                pid,
                "walking_obstructed",
                "Movement stopped before the destination",
            ));
        }
        sleep(Duration::from_millis(120)).await;
    }
}

pub(super) async fn walk(
    server: &Server,
    identity: ClientIdentity,
    initial: &ClientSnapshot,
    from: Position,
    target: Position,
    kind: LegKind,
) -> Result<Arc<ClientSnapshot>, ApiError> {
    let state = &server.state;
    let pid = identity.pid;
    // Cover both the fresh read and the command. The crossing can already be
    // in the event queue when the command response arrives.
    let mut events = state.subscribe();
    let before = current(state, identity)?;
    check(pid, initial, &before, from)?;
    if from.map_id != target.map_id {
        return Err(conflict(
            pid,
            "unexpected_map",
            "The next leg starts on a different map",
        ));
    }
    let request = if kind != LegKind::Walk {
        WalkOptions::Route(movement::WalkRouteOptions {
            route: movement::RouteOptions {
                map_id: from.map_id,
                tiles: vec![from.tile(), target.tile()],
            },
        })
    } else {
        WalkOptions::Destination(WalkDestinationOptions {
            destination: target.tile(),
        })
    };
    let fresh = commands::snapshot_for(state, identity, SnapshotFreshness::Fresh).await?;
    check(pid, initial, &fresh, from)?;
    if let LegKind::Follow {
        object_id,
        target: expected,
    }
    | LegKind::Approach {
        object_id,
        target: expected,
    }
    | LegKind::Collect {
        object_id,
        target: expected,
        ..
    } = kind
    {
        if let LegKind::Collect { allow_stacked, .. } = kind {
            super::loot::guard(pid, initial, &fresh, object_id, allow_stacked)?;
        }
        if matches!(kind, LegKind::Approach { .. })
            && !crate::api::mcp::melee::unchanged(initial, &fresh, object_id)
        {
            return Err(conflict(
                pid,
                "target_moved",
                "Target moved or changed before the step",
            ));
        }
        if fresh.world_generation != initial.world_generation
            || super::follow::target(pid, &fresh, object_id)? != expected
        {
            return Err(conflict(
                pid,
                "target_moved",
                "Target moved before the step",
            ));
        }
        if super::tile::occupied(&fresh, target.tile()) != Some(false) {
            return Err(conflict(
                pid,
                "walking_obstructed",
                "Next step is no longer open",
            ));
        }
    }
    if kind == LegKind::Patrol {
        if super::tile::occupied(&fresh, target.tile()) != Some(false) {
            return Err(conflict(
                pid,
                "patrol_tile_busy",
                "Next patrol tile is occupied",
            ));
        }
        if super::patrol::paused(server, identity) {
            return Err(conflict(pid, "patrol_paused", "Patrol paused before step"));
        }
    }
    // A fresh snapshot replaces the connection's event boundary. It can
    // include updates that will never be emitted again as individual events.
    let mut sequence = fresh.event_sequence;
    let status = movement::start_walk_for(state, identity, &fresh, request).await?;
    if status.is_error() {
        if status.failure == Some(CommandFailure::NoPath) {
            return Err(conflict(
                pid,
                "no_path",
                "The client could not find a path to the next tile",
            ));
        }
        return Err(conflict(
            pid,
            "walk_failed",
            &format!("Walk command {} failed", status.command_id),
        ));
    }
    let mut leg = Leg {
        from,
        target,
        kind,
        command_id: status.command_id,
        evidence: Evidence::None,
    };
    let step_deadline = Instant::now() + STEP_TIMEOUT;
    let mut waiting_reported = false;
    loop {
        let next = wait::next_update(&mut events, identity, sequence);
        let update = if kind == LegKind::DelayedGateway && leg.evidence != Evidence::OnExit {
            timeout_at(step_deadline, next)
                .await
                .map_err(|_| gateway_timeout(pid))??
        } else {
            next.await?
        };
        let arrival = match update {
            PublishedEvent::State { event, .. } => {
                if event.sequence != SequenceNumber::new(sequence).next().get() {
                    return Err(wait::stream_error(pid));
                }
                sequence = event.sequence;
                leg.observe(pid, &event.update)?
            }
            PublishedEvent::Snapshot {
                previous, current, ..
            } => {
                if prior_character(Some(initial), &current).is_none() {
                    return Err(wait::stream_error(pid));
                }
                let arrival = leg.refresh(pid, sequence, &previous, &current)?;
                sequence = current.event_sequence;
                arrival
            }
            _ => return Err(wait::stream_error(pid)),
        };
        if let Some(arrival) = arrival {
            if !kind.crossing() {
                return settle_walk(server, identity, initial, target).await;
            }
            let observed = current(state, identity)?;
            if prior_character(Some(initial), &observed).is_none()
                || position(pid, &observed)? != arrival
            {
                return Err(conflict(
                    pid,
                    "travel_state_changed",
                    "The observed landing is no longer current",
                ));
            }
            return Ok(observed);
        }
        if kind == LegKind::DelayedGateway && leg.evidence == Evidence::OnExit && !waiting_reported
        {
            let observed = current(state, identity)?;
            if prior_character(Some(initial), &observed).is_some()
                && Position::read(&observed) == Some(target)
                && observed.character.as_ref().is_some_and(|ch| !ch.is_walking)
            {
                waiting_reported = true;
                server
                    .travel
                    .milestone(identity, &observed, Milestone::WaitingAtExit);
            }
        }
    }
}

struct Leg {
    from: Position,
    target: Position,
    kind: LegKind,
    command_id: u32,
    evidence: Evidence,
}

impl Leg {
    // A server redraw can replace a run of events with a full observation.
    // Follow only a replacement linked to our last observation and command.
    // A broadcast overrun or an unexplained sequence gap still interrupts.
    fn refresh(
        &mut self,
        pid: u32,
        sequence: u32,
        previous: &ClientSnapshot,
        current: &ClientSnapshot,
    ) -> Result<Option<Position>, ApiError> {
        let here = position(pid, current)?;
        if current.event_sequence == sequence {
            if here.map_id != self.from.map_id
                || (self.kind.crossing() && here != self.from && here != self.target)
                || (self.evidence == Evidence::OnExit && here != self.target)
            {
                return Err(wait::stream_error(pid));
            }
            return Ok(None);
        }
        let ours = ActionSource::Command {
            command_id: self.command_id,
        };
        let before =
            prior_character(Some(previous), current).ok_or_else(|| wait::stream_error(pid))?;
        let after = current
            .character
            .as_ref()
            .ok_or_else(|| wait::stream_error(pid))?;
        if previous.event_sequence != sequence {
            return Err(wait::stream_error(pid));
        }
        if before.inventory != after.inventory
            || after.is_casting
            || after.is_action_restricted
            || current.active_field_map.is_some()
            || current.dialog.is_some()
        {
            return Err(conflict(
                pid,
                "travel_interrupted",
                "Character activity changed during a redraw",
            ));
        }
        let route_matches = current
            .planned_route
            .as_ref()
            .is_some_and(|r| r.source == ours);
        if !route_matches
            || (after.is_walking
                && matches!(after.movement_source,
            Some(source) if source != ours && source != ActionSource::Unknown))
        {
            return Err(conflict(
                pid,
                "wait_interrupted",
                "The refreshed route no longer belongs to this walk",
            ));
        }
        if here.map_id != self.from.map_id {
            // A redraw can include the landing in place of location.changed.
            // For immediate gates require a known destination and the exact
            // commanded step. A probe cannot discover a new gate this way.
            if let LegKind::Gateway {
                expected: Some(expected),
            } = self.kind
                && matches!(self.evidence, Evidence::Started | Evidence::OnExit)
                && (Position::read(previous) == Some(self.from)
                    || Position::read(previous) == Some(self.target))
                && !after.is_walking
            {
                if here != expected {
                    return Err(conflict(
                        pid,
                        "unexpected_landing",
                        "The gateway led to an unexpected map or tile",
                    ));
                }
                return Ok(Some(here));
            }
            // Timed gates also require a previous stop on this exact exit.
            if self.kind == LegKind::DelayedGateway
                && self.evidence == Evidence::OnExit
                && Position::read(previous) == Some(self.target)
                && !before.is_walking
                && !after.is_walking
            {
                return Ok(Some(here));
            }
            return Err(conflict(
                pid,
                "unexpected_map",
                "Map changed without a verified doorway step",
            ));
        }
        if !self.kind.crossing() {
            if !after.is_walking && here == self.target {
                return Ok(Some(here));
            }
            if !after.is_walking && self.evidence == Evidence::Started {
                if here.adjacent(self.target) {
                    return Ok(Some(self.target));
                }
                return Err(conflict(
                    pid,
                    "walking_obstructed",
                    "Walk ended away from its destination",
                ));
            }
        } else if here == self.target && !after.is_walking {
            if self.evidence == Evidence::None {
                return Err(wait::stream_error(pid));
            }
            self.evidence = Evidence::OnExit;
        } else if self.evidence == Evidence::OnExit || (here != self.from && here != self.target) {
            return Err(conflict(
                pid,
                "travel_interrupted",
                "The character left the doorway",
            ));
        }
        if after.is_walking {
            self.evidence = Evidence::Started;
        }
        Ok(None)
    }

    fn observe(&mut self, pid: u32, update: &StateUpdate) -> Result<Option<Position>, ApiError> {
        let crossing = self.kind.crossing();
        let ours = ActionSource::Command {
            command_id: self.command_id,
        };
        let start = TilePosition {
            x: self.from.x,
            y: self.from.y,
        };
        let target = TilePosition {
            x: self.target.x,
            y: self.target.y,
        };
        let interrupted = || {
            conflict(
                pid,
                "travel_interrupted",
                "An unrelated action or movement interrupted the walk",
            )
        };
        match update {
            StateUpdate::Action(ActionUpdate::ItemUsed { .. } | ActionUpdate::Resync { .. })
            | StateUpdate::Ability(_)
            | StateUpdate::FieldMap(_)
            | StateUpdate::Command(_)
            | StateUpdate::Lifecycle(_)
            | StateUpdate::Dialog(_) => return Err(interrupted()),
            StateUpdate::Status(s)
                if s.is_casting == Some(true) || s.is_action_restricted == Some(true) =>
            {
                return Err(interrupted());
            }
            StateUpdate::PlannedRoute(route) if !route.tiles.is_empty() => {
                if route.source != ours
                    || route.tiles.last() != Some(&target)
                    || (crossing && route.tiles != [start, target] && route.tiles != [target])
                {
                    return Err(interrupted());
                }
                // Installing a route alone does not imply the client took a step.
                if self.evidence == Evidence::None {
                    self.evidence = Evidence::Route;
                }
            }
            StateUpdate::Movement(MovementUpdate::Started {
                source,
                current,
                destination,
            }) => {
                if *source != ours
                    || *destination != Some(target)
                    || self.evidence == Evidence::OnExit
                    || (crossing && *current != start && *current != target)
                {
                    return Err(interrupted());
                }
                self.evidence = Evidence::Started;
            }
            StateUpdate::Movement(MovementUpdate::Obstructed { .. }) => {
                return Err(conflict(
                    pid,
                    "walking_obstructed",
                    "Movement was obstructed",
                ));
            }
            StateUpdate::Movement(MovementUpdate::Stopped {
                source,
                current,
                destination,
                reached_destination,
                reason,
            }) => {
                if *source != ours || *destination != Some(target) {
                    return Err(interrupted());
                }
                if *reason == MovementStopReason::Obstructed {
                    if !crossing
                        && movement::tile_distance(current.x, current.y, target.x, target.y) == 1
                    {
                        return Ok(Some(self.target));
                    }
                    return Err(conflict(
                        pid,
                        "walking_obstructed",
                        "Movement stopped before the destination",
                    ));
                }
                if *reason != MovementStopReason::Completed
                    || *current != target
                    || *reached_destination != Some(true)
                {
                    return Err(interrupted());
                }
                if !crossing {
                    return Ok(Some(self.target));
                }
                self.evidence = Evidence::OnExit;
            }
            StateUpdate::Location(location) => {
                if let Some(map) = &location.map {
                    if !crossing || map.id == self.from.map_id {
                        return Err(conflict(
                            pid,
                            "unexpected_map",
                            "Map changed outside the expected crossing",
                        ));
                    }
                    let arrival = Position {
                        map_id: map.id,
                        x: location.x,
                        y: location.y,
                    };
                    if !matches!(self.evidence, Evidence::Started | Evidence::OnExit)
                        || (self.kind == LegKind::DelayedGateway
                            && self.evidence != Evidence::OnExit)
                        || !arrival.valid()
                        || arrival.x >= map.width
                        || arrival.y >= map.height
                    {
                        return Err(conflict(
                            pid,
                            "unverified_exit",
                            "No correlated walk and valid map landing",
                        ));
                    }
                    return Ok(Some(arrival));
                }
                if crossing {
                    if (location.x, location.y) != (target.x, target.y)
                        || self.evidence == Evidence::None
                    {
                        return Err(interrupted());
                    }
                    self.evidence = Evidence::OnExit;
                }
            }
            _ => {}
        }
        Ok(None)
    }
}

pub(super) async fn approach(
    server: &Server,
    identity: ClientIdentity,
    initial: &Arc<ClientSnapshot>,
    goal: Position,
    kind: LegKind,
) -> Result<Position, ApiError> {
    let pid = identity.pid;
    let mut here = position(pid, initial)?;
    if !here.adjacent(goal) && !(here == goal && matches!(kind, LegKind::Collect { .. })) {
        let grid = super::terrain::Terrain::load(server, pid, initial).await?;
        let game = initial.clone();
        let plan = tokio::task::spawn_blocking(move || {
            grid.search(
                pid,
                &game,
                goal.tile(),
                false,
                super::terrain::GoalMode::Range { min: 1, max: 1 },
            )
        })
        .await
        .map_err(|_| wait::stream_error(pid))??;
        for tile in plan.tiles.iter().skip(1) {
            let next = Position {
                map_id: here.map_id,
                x: tile.x,
                y: tile.y,
            };
            walk(server, identity, initial, here, next, kind).await?;
            here = next;
        }
    }
    Ok(here)
}
