//! Movement events use the client stream. Confirmations and trip results are daemon-local.

use super::{
    ApiError, ClientIdentity, Condition, EventObservation, Outcome, Server, StatusCode,
    stream_error,
};
use crate::api::mcp::travel::{Notice, Report};
use rmcp::schemars;
use serde::Deserialize;

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(inline, extend("anyOf" = [{"required":["map_id"]},{"required":["name"]}]))]
pub(super) struct MapFilter {
    map_id: Option<u16>,
    /// Exact map or destination name, ignoring ASCII case.
    #[schemars(length(min = 1, max = 255))]
    name: Option<String>,
}

impl MapFilter {
    pub(super) fn valid(&self) -> bool {
        (self.map_id.is_some() || self.name.is_some())
            && self
                .name
                .as_ref()
                .is_none_or(|name| !name.trim().is_empty() && name.len() <= 255)
    }

    pub(super) fn matches(&self, id: u32, name: Option<&str>) -> bool {
        self.map_id.is_none_or(|wanted| u32::from(wanted) == id)
            && self
                .name
                .as_ref()
                .is_none_or(|wanted| name.is_some_and(|n| n.eq_ignore_ascii_case(wanted)))
    }
}

pub(super) async fn run(
    server: &Server,
    identity: ClientIdentity,
    condition: &Condition,
) -> Result<(EventObservation, Outcome), ApiError> {
    let id = match condition {
        Condition::RouteRecordingStarted { recording_id }
        | Condition::RouteRecordingStopped { recording_id }
        | Condition::RouteRecordingInterrupted { recording_id } => *recording_id,
        Condition::RouteSaved { change_id, .. } | Condition::RouteDeleted { change_id, .. } => {
            *change_id
        }
        Condition::PatrolStarted { patrol_id, .. }
        | Condition::PatrolWaypointReached { patrol_id, .. }
        | Condition::PatrolLapCompleted { patrol_id, .. }
        | Condition::PatrolPaused { patrol_id, .. }
        | Condition::PatrolCompleted { patrol_id, .. }
        | Condition::PatrolBlocked { patrol_id, .. }
        | Condition::PatrolStopped { patrol_id, .. } => *patrol_id,
        Condition::FollowStarted { follow_id }
        | Condition::FollowStopped { follow_id }
        | Condition::FollowBlocked { follow_id }
        | Condition::FollowTargetLost { follow_id } => *follow_id,
        Condition::MapExitRecorded { probe_id } => *probe_id,
        Condition::TravelCompleted { travel_id }
        | Condition::TravelFailed { travel_id }
        | Condition::TravelLegCompleted { travel_id, .. }
        | Condition::TravelWaitingAtExit { travel_id, .. }
        | Condition::TravelCancelled { travel_id } => *travel_id,
        _ => return std::future::pending().await,
    };
    let matches = |report: &Report| {
        if report.identity != identity {
            return false;
        }
        let actual = match (condition, &report.notice) {
            (Condition::RouteRecordingStarted { .. }, Notice::Recording(r))
                if r.state == "started" =>
            {
                r.recording_id
            }
            (Condition::RouteRecordingStopped { .. }, Notice::Recording(r))
                if r.state == "stopped" =>
            {
                r.recording_id
            }
            (Condition::RouteRecordingInterrupted { .. }, Notice::Recording(r))
                if r.state == "interrupted" =>
            {
                r.recording_id
            }
            (Condition::RouteSaved { name, .. }, Notice::Route(r))
                if r.action == "saved"
                    && name.as_ref().is_none_or(|n| r.name.eq_ignore_ascii_case(n)) =>
            {
                r.change_id
            }
            (Condition::RouteDeleted { name, .. }, Notice::Route(r))
                if r.action == "deleted"
                    && name.as_ref().is_none_or(|n| r.name.eq_ignore_ascii_case(n)) =>
            {
                r.change_id
            }
            (
                Condition::RouteRecordingStarted { .. }
                | Condition::RouteRecordingStopped { .. }
                | Condition::RouteRecordingInterrupted { .. }
                | Condition::RouteSaved { .. }
                | Condition::RouteDeleted { .. },
                _,
            ) => return false,
            (Condition::PatrolStarted { .. }, Notice::Patrol(s)) if s.state == "started" => {
                s.patrol_id
            }
            (
                Condition::PatrolWaypointReached {
                    waypoint_index,
                    lap,
                    ..
                },
                Notice::Patrol(s),
            ) if s.state == "waypoint_reached"
                && waypoint_index.is_none_or(|i| usize::from(i.get()) == s.waypoint_index)
                && lap.is_none_or(|l| l.get() == s.lap) =>
            {
                s.patrol_id
            }
            (Condition::PatrolLapCompleted { lap, .. }, Notice::Patrol(s))
                if s.state == "lap_completed" && lap.is_none_or(|l| l.get() == s.lap) =>
            {
                s.patrol_id
            }
            (Condition::PatrolPaused { .. }, Notice::Patrol(s)) if s.state == "paused" => {
                s.patrol_id
            }
            (Condition::PatrolCompleted { .. }, Notice::Patrol(s)) if s.state == "completed" => {
                s.patrol_id
            }
            (Condition::PatrolBlocked { .. }, Notice::Patrol(s)) if s.state == "blocked" => {
                s.patrol_id
            }
            (Condition::PatrolStopped { .. }, Notice::Patrol(s)) if s.terminal() => s.patrol_id,
            (
                Condition::PatrolStarted { .. }
                | Condition::PatrolWaypointReached { .. }
                | Condition::PatrolLapCompleted { .. }
                | Condition::PatrolPaused { .. }
                | Condition::PatrolCompleted { .. }
                | Condition::PatrolBlocked { .. }
                | Condition::PatrolStopped { .. },
                _,
            ) => return false,
            (Condition::FollowStarted { .. }, Notice::Follow(s)) if s.reason.is_none() => {
                s.follow_id
            }
            (Condition::FollowStopped { .. }, Notice::Follow(s)) if s.reason.is_some() => {
                s.follow_id
            }
            (Condition::FollowBlocked { .. }, Notice::Follow(s)) if s.blocked() => s.follow_id,
            (Condition::FollowTargetLost { .. }, Notice::Follow(s))
                if s.reason.as_deref() == Some("follow_target_lost") =>
            {
                s.follow_id
            }
            (
                Condition::FollowStarted { .. }
                | Condition::FollowStopped { .. }
                | Condition::FollowTargetLost { .. }
                | Condition::FollowBlocked { .. },
                _,
            ) => return false,
            (Condition::MapExitRecorded { .. }, Notice::Recorded(r)) => r.probe_id,
            (Condition::MapExitRecorded { .. }, _) => return false,
            (Condition::TravelLegCompleted { leg, .. }, Notice::LegCompleted(r))
            | (Condition::TravelWaitingAtExit { leg, .. }, Notice::WaitingAtExit(r))
                if leg.is_none_or(|n| usize::from(n.get()) == r.leg) =>
            {
                r.travel_id
            }
            (Condition::TravelCompleted { .. }, Notice::Completed(r)) => r.travel_id,
            (Condition::TravelFailed { .. }, Notice::Failed(r)) => r.travel_id,
            (Condition::TravelCancelled { .. }, Notice::Failed(r)) if r.cancelled() => r.travel_id,
            // A specific trip cannot produce any more milestones once it ends.
            (_, Notice::Completed(r)) if id.is_some() => r.travel_id,
            (_, Notice::Failed(r)) if id.is_some() => r.travel_id,
            _ => return false,
        };
        id.is_none_or(|expected| expected.get() == actual)
    };
    let (mut recent, mut events) = server.travel.subscribe(identity, id.is_some(), matches);
    loop {
        let report = match recent.take() {
            Some(report) => report,
            None => events
                .recv()
                .await
                .map_err(|_| stream_error(identity.pid))?,
        };
        if !matches(&report) {
            continue;
        }
        let outcome = match report.notice {
            Notice::Recording(r) => match condition {
                Condition::RouteRecordingStarted { .. } => Outcome::RouteRecordingStarted(r),
                Condition::RouteRecordingStopped { .. } => Outcome::RouteRecordingStopped(r),
                Condition::RouteRecordingInterrupted { .. } => {
                    Outcome::RouteRecordingInterrupted(r)
                }
                _ => continue,
            },
            Notice::Route(r) => match condition {
                Condition::RouteSaved { .. } => Outcome::RouteSaved(r),
                Condition::RouteDeleted { .. } => Outcome::RouteDeleted(r),
                _ => continue,
            },
            Notice::Patrol(s) => match condition {
                Condition::PatrolStarted { .. } => Outcome::PatrolStarted(s),
                Condition::PatrolWaypointReached { .. } => Outcome::PatrolWaypointReached(s),
                Condition::PatrolLapCompleted { .. } => Outcome::PatrolLapCompleted(s),
                Condition::PatrolPaused { .. } => Outcome::PatrolPaused(s),
                Condition::PatrolCompleted { .. } => Outcome::PatrolCompleted(s),
                Condition::PatrolBlocked { .. } => Outcome::PatrolBlocked(s),
                Condition::PatrolStopped { .. } => Outcome::PatrolStopped(s),
                _ => continue,
            },
            Notice::Follow(s) => match condition {
                Condition::FollowStarted { .. } => Outcome::FollowStarted(s),
                Condition::FollowStopped { .. } => Outcome::FollowStopped(s),
                Condition::FollowTargetLost { .. } => Outcome::FollowTargetLost(s),
                Condition::FollowBlocked { .. } => Outcome::FollowBlocked(s),
                _ => continue,
            },
            Notice::Recorded(r) => Outcome::MapExitRecorded(r),
            Notice::LegCompleted(r) => Outcome::TravelLegCompleted(r),
            Notice::WaitingAtExit(r) => Outcome::TravelWaitingAtExit(r),
            Notice::Failed(r)
                if r.cancelled() && matches!(condition, Condition::TravelCancelled { .. }) =>
            {
                Outcome::TravelCancelled(r)
            }
            Notice::Completed(_) if !matches!(condition, Condition::TravelCompleted { .. }) => {
                return Err(ApiError::new(
                    StatusCode::CONFLICT,
                    "travel_completed",
                    "The selected trip already succeeded",
                    Some(identity.pid),
                ));
            }
            Notice::Failed(r) if !matches!(condition, Condition::TravelFailed { .. }) => {
                return Err(ApiError::new(
                    StatusCode::CONFLICT,
                    "travel_failed",
                    r.reason,
                    Some(identity.pid),
                ));
            }
            Notice::Completed(r) => Outcome::TravelCompleted(r),
            Notice::Failed(r) => Outcome::TravelFailed(r),
        };
        return Ok((report.observation, outcome));
    }
}
