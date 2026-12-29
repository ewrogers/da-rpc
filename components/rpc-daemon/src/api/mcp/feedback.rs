//! Retained game feedback and command-correlated Look replies.

use super::{
    ApiError, ApiState, Destination, Server, ToolResult, command, output, result, snapshot, wait,
};
use crate::{
    api::{invalid_message_query, message_filter},
    commands::{self, LOOK_TIMEOUT_MS},
    messages::{DEFAULT_MESSAGE_COUNT, MAX_MESSAGE_COUNT, MessageChannel, Messages},
    stream::{EventObservation, LookResult, PublishedEvent},
};
use axum::http::StatusCode;
use darpc_model::{ClientMessage, StateUpdate};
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

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(inline, extend("not" = {"required":["channel","channels"]}))]
pub(super) struct MessageFilter {
    /// One channel. Defaults to system feedback when both selectors are omitted.
    #[schemars(with = "GameChannel", extend("default" = "system"))]
    channel: Option<GameChannel>,
    /// Match any of these channels. Omit channel when using this list.
    #[schemars(length(min = 1, max = 7))]
    channels: Option<Vec<GameChannel>>,
    /// Exact sender name, ignoring ASCII case. Messages without a sender cannot match this filter.
    #[schemars(length(min = 1, max = darpc_protocol::MAX_MESSAGE_NAME_LEN))]
    sender: Option<String>,
    /// Optional literal substring, ignoring ASCII case.
    #[schemars(length(min = 1, max = 256))]
    contains: Option<String>,
}

impl MessageFilter {
    pub(super) fn validate(&self) -> Result<(), &'static str> {
        if self.channel.is_some() && self.channels.is_some() {
            return Err("Use either channel or channels");
        }
        if self
            .channels
            .as_ref()
            .is_some_and(|list| !(1..=7).contains(&list.len()))
        {
            return Err("Select one through seven game channels");
        }
        if self.sender.as_ref().is_some_and(|name| {
            name.trim().is_empty() || name.len() > darpc_protocol::MAX_MESSAGE_NAME_LEN
        }) {
            return Err("Sender must be nonblank and at most 15 bytes");
        }
        if self
            .contains
            .as_ref()
            .is_some_and(|text| text.trim().is_empty() || text.chars().count() > 256)
        {
            return Err("contains must be nonblank and at most 256 characters");
        }
        Ok(())
    }

    pub(super) fn matches(&self, message: &ClientMessage) -> bool {
        let channel = MessageChannel::from(message.kind);
        let selected = match &self.channels {
            Some(list) => list
                .iter()
                .any(|&entry| channel == MessageChannel::from(entry)),
            None => channel == MessageChannel::from(self.channel.unwrap_or_default()),
        };
        selected
            && !message.text.trim().is_empty()
            && self.sender.as_ref().is_none_or(|expected| {
                message
                    .sender
                    .as_ref()
                    .is_some_and(|name| name.eq_ignore_ascii_case(expected))
            })
            && self.contains.as_ref().is_none_or(|text| {
                !text.is_empty()
                    && message
                        .text
                        .as_bytes()
                        .windows(text.len())
                        .any(|part| part.eq_ignore_ascii_case(text.as_bytes()))
            })
    }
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
            let PublishedEvent::State { event, .. } =
                wait::next_update(&mut events, identity, baseline).await?
            else {
                continue;
            };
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
