//! Who replies are point-in-time command results, separate from the snapshot stream.

use super::{
    ApiError, ClientIdentity, ClientLifecycle, Condition, EventObservation, Outcome, Server,
    StatusCode, selected, snapshot,
};
use crate::commands::who::{self, UserState};
use darpc_model::WhoList;
use rmcp::schemars;
use serde::Deserialize;
use std::time::Duration;
use tokio::time::{Instant, sleep_until};

const INTERVAL: Duration = Duration::from_secs(2);

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(inline)]
pub(super) struct Filter {
    /// Exact player name, ignoring ASCII case.
    #[schemars(length(min = 1, max = darpc_protocol::MAX_WHO_NAME_LEN))]
    pub(super) name: String,
    /// Optional state to match in the new Who reply.
    state: Option<UserState>,
}

#[derive(Clone)]
pub(in crate::api::mcp) struct WhoSample {
    received: Instant,
    received_tick_ms: u32,
    list: WhoList,
}

impl WhoSample {
    fn check(
        &self,
        pid: u32,
        name: &str,
        condition: &Condition,
        previous: &mut Option<UserState>,
    ) -> Result<Option<Outcome>, ApiError> {
        let mut players = self
            .list
            .players
            .iter()
            .filter(|p| p.name.eq_ignore_ascii_case(name));
        let player = players.next();
        if self.list.players.len() != usize::from(self.list.country_count)
            || players.next().is_some()
        {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "invalid_who_list",
                "The Who list is incomplete or the player name is ambiguous",
                Some(pid),
            ));
        }
        let received_tick_ms = self.received_tick_ms;
        let Some(player) = player else {
            *previous = None;
            return Ok(
                matches!(condition, Condition::PlayerOffline { .. }).then(|| {
                    Outcome::PlayerOffline {
                        name: name.to_owned(),
                        received_tick_ms,
                    }
                }),
            );
        };
        let state = UserState::from(player.state);
        let before = previous.replace(state);
        Ok(match condition {
            Condition::PlayerOnline(filter) if filter.state.is_none_or(|s| s == state) => {
                Some(Outcome::PlayerOnline {
                    name: player.name.clone(),
                    state,
                    received_tick_ms,
                })
            }
            Condition::PlayerStatusChanged(filter) if filter.state.is_none_or(|s| s == state) => {
                before
                    .filter(|&s| s != state)
                    .map(|previous_state| Outcome::PlayerStatusChanged {
                        name: player.name.clone(),
                        previous_state,
                        state,
                        received_tick_ms,
                    })
            }
            _ => None,
        })
    }
}

fn observation(server: &Server, identity: ClientIdentity) -> Result<EventObservation, ApiError> {
    let registry = server.state.snapshot();
    let current = snapshot::current(selected(&registry, identity)?)?;
    if current.lifecycle != ClientLifecycle::InGame {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "client_not_in_game",
            "The client must be in game to request the Who list",
            Some(identity.pid),
        ));
    }
    Ok(EventObservation::from_snapshot(
        identity.pid,
        identity,
        current,
    ))
}

pub(super) async fn run(
    server: &Server,
    identity: ClientIdentity,
    condition: &Condition,
) -> Result<(EventObservation, Outcome), ApiError> {
    let name = match condition {
        Condition::PlayerOnline(filter) | Condition::PlayerStatusChanged(filter) => &filter.name,
        Condition::PlayerOffline { name } => name,
        _ => return std::future::pending().await,
    };
    // Only overlapping waits retain a list. Each waiter owns its own change baseline.
    let samples = server.who_samples.for_client(identity);
    let started = Instant::now();
    let mut previous = None;
    loop {
        let next = {
            let mut shared = samples.lock().await;
            observation(server, identity)?;
            let sample = match shared.as_ref() {
                Some(sample) if sample.received.elapsed() < INTERVAL => sample,
                _ => {
                    let (status, list) =
                        who::request(&server.state, identity.pid, identity).await?;
                    shared.insert(WhoSample {
                        received: Instant::now(),
                        received_tick_ms: status
                            .completed_tick_ms
                            .unwrap_or(status.enqueued_tick_ms),
                        list,
                    })
                }
            };
            if sample.received >= started
                && let Some(outcome) = sample.check(identity.pid, name, condition, &mut previous)?
            {
                return Ok((observation(server, identity)?, outcome));
            }
            sample.received + INTERVAL
        };
        sleep_until(next).await;
    }
}
