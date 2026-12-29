//! Named NPC requests share the REST chant builders and command lifecycle.

use super::{ApiError, ApiState, CommandStatus};
use crate::commands::chant;
use axum::http::StatusCode;
use darpc_protocol::ChantText;
use rmcp::schemars;
use serde::{Deserialize, Deserializer};

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct BankItem {
    client: String,
    /// Exact case-sensitive item name, including punctuation and spacing.
    #[schemars(length(min = 1))]
    name: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct SellItem {
    client: String,
    /// Exact case-sensitive item name, including punctuation and spacing.
    #[schemars(length(min = 1))]
    name: String,
    /// Sell every copy of this named item.
    #[serde(default)]
    all: bool,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(extend(
    "if" = {"required":["all"], "properties":{"all":{"const":true}}},
    "then" = {"not":{"required":["name"]}},
    "else" = {"required":["name"]}
))]
pub(super) struct RepairItem {
    client: String,
    /// Exact case-sensitive item name. Omit only when repairing all gear.
    #[serde(
        default,
        deserialize_with = "provided_name",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "String", length(min = 1))]
    name: Option<String>,
    /// Repair all eligible gear. Omit name when true.
    #[serde(default)]
    all: bool,
}

// An explicit null must not turn a malformed single-item request into repair all.
fn provided_name<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    String::deserialize(deserializer).map(Some)
}

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, "invalid_item", message, None)
}

async fn named(
    state: &ApiState,
    client: &str,
    name: &str,
    build: fn(&str) -> Option<ChantText>,
) -> Result<CommandStatus, ApiError> {
    if name.trim().is_empty() || name.bytes().any(|b| b.is_ascii_control()) {
        return Err(invalid("Supply a nonblank, printable ASCII item name"));
    }
    chant::execute(state, client, build(name)).await
}

impl BankItem {
    pub(super) async fn deposit(&self, state: &ApiState) -> Result<CommandStatus, ApiError> {
        named(state, &self.client, &self.name, ChantText::deposit).await
    }

    pub(super) async fn withdraw(&self, state: &ApiState) -> Result<CommandStatus, ApiError> {
        named(state, &self.client, &self.name, ChantText::withdraw).await
    }
}

impl SellItem {
    pub(super) async fn sell(&self, state: &ApiState) -> Result<CommandStatus, ApiError> {
        let build = if self.all {
            ChantText::sell_all
        } else {
            // "buy my all <name>" is the bulk command even if all came from the name.
            if self
                .name
                .split_ascii_whitespace()
                .next()
                .is_some_and(|word| word.eq_ignore_ascii_case("all"))
            {
                return Err(invalid(
                    "Use all=true and supply only the item name to sell all",
                ));
            }
            ChantText::sell
        };
        named(state, &self.client, &self.name, build).await
    }
}

impl RepairItem {
    pub(super) async fn repair(&self, state: &ApiState) -> Result<CommandStatus, ApiError> {
        match (self.all, self.name.as_deref()) {
            (false, Some(name)) => named(state, &self.client, name, ChantText::repair).await,
            (true, None) => {
                chant::execute(state, &self.client, Some(ChantText::repair_all())).await
            }
            _ => Err(invalid("Supply either an item name or all=true for repair")),
        }
    }
}
