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
        Condition::MapExitRecorded { probe_id } => *probe_id,
        Condition::TravelCompleted { travel_id } | Condition::TravelFailed { travel_id } => {
            *travel_id
        }
        _ => return std::future::pending().await,
    };
    let matches = |report: &Report| {
        if report.identity != identity {
            return false;
        }
        let actual = match (condition, &report.notice) {
            (Condition::MapExitRecorded { .. }, Notice::Recorded(r)) => r.probe_id,
            (Condition::TravelCompleted { .. }, Notice::Completed(r)) => r.travel_id,
            (Condition::TravelFailed { .. }, Notice::Failed(r)) => r.travel_id,
            (Condition::TravelCompleted { .. }, Notice::Failed(r)) if id.is_some() => r.travel_id,
            (Condition::TravelFailed { .. }, Notice::Completed(r)) if id.is_some() => r.travel_id,
            _ => return false,
        };
        id.is_none_or(|expected| expected.get() == actual)
    };
    let (mut recent, mut events) = server.travel.subscribe(|r| id.is_some() && matches(r));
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
            Notice::Recorded(r) => Outcome::MapExitRecorded(r),
            Notice::Completed(_) if matches!(condition, Condition::TravelFailed { .. }) => {
                return Err(ApiError::new(
                    StatusCode::CONFLICT,
                    "travel_completed",
                    "The selected trip already succeeded",
                    Some(identity.pid),
                ));
            }
            Notice::Failed(r) if matches!(condition, Condition::TravelCompleted { .. }) => {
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
