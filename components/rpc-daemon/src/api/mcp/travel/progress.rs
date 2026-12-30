//! Keep each trip's milestones together so a late waiter can recover a fast crossing.

use super::{
    ApiError, ClientIdentity, ClientSnapshot, EventObservation, Failed, Gateway, NonZeroU64,
    Notice, Plan, Position, Report, Server, StatusCode, Travel, snapshot,
};
use rmcp::schemars;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(in crate::api::mcp) struct GetTravelStatus {
    client: String,
    /// Defaults to the active trip, then the most recent finished trip on this client.
    travel_id: Option<NonZeroU64>,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Phase {
    Starting,
    ApproachingExit,
    Crossing,
    WaitingAtExit,
    Settling,
    WalkingToDestination,
}

#[derive(Clone, Debug, Serialize)]
pub(in crate::api::mcp) struct Progress {
    pub(in crate::api::mcp) travel_id: u64,
    pub(in crate::api::mcp) leg: usize,
    total_legs: usize,
    remaining_crossings: usize,
    position: Position,
    gateway: Option<Gateway>,
}

pub(super) struct Trip {
    id: u64,
    plan: Plan,
    phase: Phase,
    completed: usize,
    // At most one wait and completion per gateway, plus one final walk.
    pub(super) milestones: Vec<Report>,
}

pub(super) struct Finished {
    pub(super) trip: Option<Trip>,
    pub(super) report: Report,
    pub(super) position: Option<Position>,
}

impl Plan {
    pub(super) fn final_walk(&self) -> Option<Position> {
        let tile = self.destination?;
        let from = self.gateways.last().map_or(self.start, |g| g.arrival);
        (tile != from.tile()).then_some(Position {
            map_id: self.map_id,
            x: tile.x,
            y: tile.y,
        })
    }

    fn total_legs(&self) -> usize {
        self.gateways.len() + usize::from(self.final_walk().is_some())
    }
}

impl Trip {
    pub(super) fn new(id: u64, plan: &Plan) -> Self {
        Self {
            id,
            plan: plan.clone(),
            phase: Phase::Starting,
            completed: 0,
            milestones: vec![],
        }
    }

    fn remaining(&self) -> usize {
        self.plan.gateways.len().saturating_sub(self.completed)
    }

    fn status(&self, position: Option<Position>, terminal: Option<&Notice>) -> Status {
        let (state, error) = match terminal {
            Some(Notice::Completed(_)) => (State::Completed, None),
            Some(Notice::Failed(f)) if f.cancelled() => (State::Cancelled, Some(f)),
            Some(Notice::Failed(f)) => (State::Failed, Some(f)),
            _ => (State::Running, None),
        };
        let running = terminal.is_none();
        let total_legs = self.plan.total_legs();
        Status {
            state,
            details: Some(Details {
                travel_id: self.id,
                position,
                phase: running.then_some(self.phase),
                waiting_at_exit: running && self.phase == Phase::WaitingAtExit,
                current_leg: (running && self.completed < total_legs).then_some(self.completed + 1),
                completed_legs: self.completed,
                total_legs,
                remaining_crossings: self.remaining(),
                current_gateway: self
                    .plan
                    .gateways
                    .get(self.completed)
                    .copied()
                    .filter(|_| running),
                plan: self.plan.clone(),
                error: error.cloned(),
            }),
        }
    }
}

impl Failed {
    pub(in crate::api::mcp) fn cancelled(&self) -> bool {
        self.reason == "travel_cancelled"
    }
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum State {
    Idle,
    Running,
    Completed,
    Failed,
    Cancelled,
}

pub(super) enum Milestone {
    WaitingAtExit,
    LegCompleted,
}

#[derive(Serialize)]
pub(in crate::api::mcp) struct Status {
    state: State,
    #[serde(flatten)]
    details: Option<Details>,
}

#[derive(Serialize)]
struct Details {
    travel_id: u64,
    position: Option<Position>,
    phase: Option<Phase>,
    waiting_at_exit: bool,
    current_leg: Option<usize>,
    completed_legs: usize,
    total_legs: usize,
    remaining_crossings: usize,
    current_gateway: Option<Gateway>,
    plan: Plan,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<Failed>,
}

pub(in crate::api::mcp) fn get(server: &Server, args: GetTravelStatus) -> Result<Status, ApiError> {
    let (identity, current) = snapshot::resolve(&server.state, &args.client)?;
    let sessions = server.travel.sessions();
    let wanted = |t: &&Trip| args.travel_id.is_none_or(|id| id.get() == t.id);
    if let Some(trip) = sessions
        .active
        .get(&identity)
        .and_then(|a| a.trip.as_ref())
        .filter(wanted)
    {
        return Ok(trip.status(Position::read(&current), None));
    }
    for done in sessions.recent.iter().rev() {
        if done.report.identity == identity
            && let Some(trip) = done.trip.as_ref().filter(wanted)
        {
            return Ok(trip.status(done.position, Some(&done.report.notice)));
        }
    }
    if args.travel_id.is_some() {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "travel_not_found",
            "No active or recent trip with this ID for this client",
            Some(identity.pid),
        ));
    }
    Ok(Status {
        state: State::Idle,
        details: None,
    })
}

impl Travel {
    pub(super) fn phase(&self, identity: ClientIdentity, phase: Phase) {
        if let Some(trip) = self
            .sessions()
            .active
            .get_mut(&identity)
            .and_then(|a| a.trip.as_mut())
        {
            trip.phase = phase;
        }
    }

    pub(super) fn milestone(
        &self,
        identity: ClientIdentity,
        snapshot: &ClientSnapshot,
        milestone: Milestone,
    ) {
        let mut sessions = self.sessions();
        let Some(trip) = sessions
            .active
            .get_mut(&identity)
            .and_then(|a| a.trip.as_mut())
        else {
            return; // A probe has no trip or progress events.
        };
        let Some(position) = Position::read(snapshot) else {
            return;
        };
        let gateway = trip.plan.gateways.get(trip.completed).copied();
        let leg = trip.completed + 1;
        let notice = match milestone {
            Milestone::WaitingAtExit => {
                trip.phase = Phase::WaitingAtExit;
                Notice::WaitingAtExit
            }
            Milestone::LegCompleted => {
                trip.completed += 1;
                trip.phase = Phase::Settling;
                Notice::LegCompleted
            }
        };
        let progress = Progress {
            travel_id: trip.id,
            leg,
            total_legs: trip.plan.total_legs(),
            remaining_crossings: trip.remaining(),
            position,
            gateway,
        };
        let report = Report {
            identity,
            observation: EventObservation::from_snapshot(identity.pid, identity, snapshot),
            notice: notice(progress),
        };
        trip.milestones.push(report.clone());
        let _ = self.reports.send(report);
    }
}
