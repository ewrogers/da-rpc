//! Retained game feedback and command-correlated Look replies.

use super::{
    ApiError, ApiState, Destination, Server, ToolResult, command, output, result, snapshot, wait,
};
use crate::{
    api::{invalid_message_query, message_filter},
    commands::{self, LOOK_TIMEOUT_MS},
    messages::{DEFAULT_MESSAGE_COUNT, MAX_MESSAGE_COUNT, MessageChannel, Messages},
    stream::{EventObservation, LookResult},
};
use axum::http::StatusCode;
use darpc_model::StateUpdate;
use rmcp::{
    schemars,
    service::{RequestContext, RoleServer},
};
use serde::{Deserialize, Serialize};
use std::time::Duration;

// Only game channels that have both retained history and live events.
#[derive(Clone, Copy, Default, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(inline)]
pub(super) enum GameChannel {
    Say,
    Shout,
    Whisper,
    Guild,
    Group,
    #[default]
    System,
    World,
}

impl From<GameChannel> for MessageChannel {
    fn from(channel: GameChannel) -> Self {
        match channel {
            GameChannel::Say => Self::Say,
            GameChannel::Shout => Self::Shout,
            GameChannel::Whisper => Self::Whisper,
            GameChannel::Guild => Self::Guild,
            GameChannel::Group => Self::Group,
            GameChannel::System => Self::System,
            GameChannel::World => Self::World,
        }
    }
}

fn system_only() -> Vec<GameChannel> {
    vec![GameChannel::System]
}

const fn default_count() -> usize {
    DEFAULT_MESSAGE_COUNT
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct GetMessages {
    /// PID as a string or character name.
    client: String,
    /// Only include these game channels. Defaults to system feedback.
    #[serde(default = "system_only")]
    #[schemars(length(min = 1, max = 7))]
    channels: Vec<GameChannel>,
    /// Only messages newer than this ISO 8601 timestamp with a UTC offset.
    since: Option<String>,
    /// Number of matching messages to skip, newest first.
    #[serde(default)]
    skip: usize,
    #[serde(default = "default_count")]
    #[schemars(range(min = 1, max = MAX_MESSAGE_COUNT))]
    count: usize,
}

pub(super) fn messages(state: &ApiState, args: GetMessages) -> Result<Messages, ApiError> {
    if !(1..=7).contains(&args.channels.len()) {
        return Err(invalid_message_query(
            "Select one through seven game channels",
        ));
    }
    let filter = message_filter(
        Some(
            args.channels
                .into_iter()
                .map(MessageChannel::from)
                .collect(),
        ),
        args.since.as_deref(),
        args.skip,
        args.count,
    )?;
    let (identity, _) = snapshot::resolve(state, &args.client)?;
    Ok(state.messages(identity, &filter))
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(extend("dependentRequired" = {"x": ["y"], "y": ["x"]}))]
pub(super) struct LookAt {
    /// PID as a string or character name.
    client: String,
    /// Zero-based column. Omit both coordinates to look ahead.
    #[schemars(range(min = 0, max = u16::MAX))]
    x: Option<i32>,
    /// Zero-based row on the current map.
    #[schemars(range(min = 0, max = u16::MAX))]
    y: Option<i32>,
}

pub(super) async fn look(
    server: &Server,
    args: LookAt,
    context: RequestContext<RoleServer>,
) -> ToolResult {
    let position = match (args.x, args.y) {
        (Some(x), Some(y)) => Some(Destination { x, y }),
        (None, None) => None,
        _ => {
            return result::<()>(Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_destination",
                "Provide both x and y or neither",
                None,
            )));
        }
    };
    let state = &server.state;
    // A fast reply may already be queued when the command returns its ID.
    let mut events = state.subscribe();
    let (identity, baseline, status) =
        match commands::look::inspect(state, &args.client, position).await {
            Ok(value) => value,
            Err(error) => return command(Err(error)),
        };
    if status.is_error() {
        return command(Ok(status));
    }

    let receive = async {
        loop {
            let (event, _) = wait::next_event(&mut events, identity, baseline).await?;
            let observation = EventObservation::new(identity.pid, identity, &event);
            if let StateUpdate::Look(reply) = event.update
                && reply.command_id == status.command_id
            {
                snapshot::current(wait::selected(&state.snapshot(), identity)?)?;
                return Ok(LookResult::from_model(observation, reply));
            }
        }
    };
    let reply: Result<LookResult, ApiError> = tokio::select! {
        biased;
        () = server.shutdown.clone().cancelled() => Err(wait::stream_error(identity.pid)),
        () = context.ct.cancelled() => Err(wait::stream_error(identity.pid)),
        () = tokio::time::sleep(Duration::from_millis(LOOK_TIMEOUT_MS.into())) => Err(ApiError::new(
            StatusCode::GATEWAY_TIMEOUT, "look_timeout", "No matching Look result arrived. Check the command before retrying", Some(identity.pid))),
        reply = receive => reply,
    };
    match reply {
        Ok(data) => output(data, false),
        Err(error) => output(
            serde_json::json!({"command":status,"error":error.body.error}),
            true,
        ),
    }
}
