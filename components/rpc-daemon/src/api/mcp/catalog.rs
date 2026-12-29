//! Read the active merchant page. Only a reviewed Buy page can submit a purchase.

use super::{ApiError, ApiState, CommandStatus, dialog, snapshot};
use crate::{
    api::resolve_client, dialog::ItemListSource, registry::ClientIdentity,
    state::ObservationMetadata,
};
use axum::http::StatusCode;
use darpc_model::{
    ClientLifecycle, ClientSnapshot, DialogInteraction, DialogItem, DialogKind, DialogState,
};
use rmcp::schemars;
use serde::{Deserialize, Serialize};
use std::{num::NonZeroU32, sync::Arc};

const fn default_count() -> u16 {
    20
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Browse {
    client: String,
    /// Match a substring of the item name, ignoring ASCII case.
    #[schemars(length(min = 1))]
    name: Option<String>,
    /// Matching rows to skip. Original dialog indexes are preserved.
    #[serde(default)]
    skip: u16,
    #[serde(default = "default_count")]
    #[schemars(range(min = 1, max = 100))]
    count: u16,
}

#[derive(Serialize)]
pub(super) struct Catalog {
    observation: ObservationMetadata,
    revision: u32,
    npc_id: u32,
    npc: Option<String>,
    total: usize,
    items: Vec<Row>,
}

#[derive(Serialize)]
struct Row {
    index: u16,
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    price: Option<u32>,
    available_quantity: Option<u8>,
}

fn invalid(pid: u32, message: &str) -> ApiError {
    ApiError::new(
        StatusCode::BAD_REQUEST,
        "invalid_merchant_request",
        message,
        Some(pid),
    )
}

fn conflict(pid: u32, code: &str, message: &str) -> ApiError {
    ApiError::new(StatusCode::CONFLICT, code, message, Some(pid))
}

fn ready(pid: u32, current: &ClientSnapshot) -> Result<&DialogState, ApiError> {
    let page = current
        .dialog
        .as_ref()
        .filter(|p| current.lifecycle == ClientLifecycle::InGame && p.kind == DialogKind::Merchant)
        .ok_or_else(|| conflict(pid, "dialog_unavailable", "Open a merchant dialog first"))?;
    if page.response_pending {
        return Err(conflict(
            pid,
            "dialog_pending",
            "Wait for the merchant's response",
        ));
    }
    Ok(page)
}

struct List {
    identity: ClientIdentity,
    snapshot: Arc<ClientSnapshot>,
    source: Option<ItemListSource>,
}

impl List {
    fn resolve(state: &ApiState, client: &str) -> Result<Self, ApiError> {
        let registry = state.snapshot();
        let client = resolve_client(&registry, client)?;
        Ok(Self {
            identity: snapshot::connected(client)?,
            snapshot: Arc::clone(snapshot::current(client)?),
            source: client.item_list_source,
        })
    }

    fn items(&self, source: ItemListSource) -> Result<(&DialogState, &[DialogItem]), ApiError> {
        let pid = self.identity.pid;
        let page = ready(pid, &self.snapshot)?;
        if self.source == Some(source)
            && let DialogInteraction::Items(rows) = &page.interaction
        {
            return Ok((page, rows));
        }
        let message = match source {
            ItemListSource::Shop => "Use respond_dialog to select Buy and wait for the shop list",
            ItemListSource::Bank => {
                "Use respond_dialog to select Withdraw Item and wait for the bank list"
            }
        };
        Err(conflict(pid, "wrong_merchant_page", message))
    }
}

pub(super) fn browse(
    state: &ApiState,
    args: Browse,
    source: ItemListSource,
) -> Result<Catalog, ApiError> {
    let list = List::resolve(state, &args.client)?;
    let pid = list.identity.pid;
    if !(1..=100).contains(&args.count)
        || args
            .name
            .as_ref()
            .is_some_and(|name| name.trim().is_empty())
    {
        return Err(invalid(
            pid,
            "Use a nonblank name filter and a count from 1 through 100",
        ));
    }
    let (page, rows) = list.items(source)?;
    let mut total = 0;
    let mut items = Vec::new();
    for row in rows {
        if let Some(query) = &args.name
            && !row.name.as_ref().is_some_and(|name| {
                name.as_bytes()
                    .windows(query.len())
                    .any(|part| part.eq_ignore_ascii_case(query.as_bytes()))
            })
        {
            continue;
        }
        total += 1;
        if total <= usize::from(args.skip) || items.len() >= usize::from(args.count) {
            continue;
        }
        items.push(Row {
            index: row.index,
            name: row.name.clone(),
            price: if source == ItemListSource::Shop {
                row.value
            } else {
                None
            },
            available_quantity: row.available_quantity,
        });
    }
    Ok(Catalog {
        observation: ObservationMetadata::from_model(pid, &list.snapshot),
        revision: page.revision,
        npc_id: page.target.id,
        npc: page.speaker.name.clone(),
        total,
        items,
    })
}

const fn one() -> u8 {
    1
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct BuyItem {
    client: String,
    /// Current shop revision from get_shop_items.
    revision: NonZeroU32,
    /// Full item name, ignoring ASCII case.
    #[schemars(length(min = 1))]
    name: String,
    /// Original index from get_shop_items. Only extended rows can distinguish duplicate names.
    index: Option<u16>,
    /// More than one requires an explicit available_quantity on this row.
    #[serde(default = "one")]
    #[schemars(range(min = 1))]
    quantity: u8,
    /// Maximum total displayed cost in gold for this order.
    max_price: Option<u32>,
}

pub(super) async fn buy(state: &ApiState, args: BuyItem) -> Result<CommandStatus, ApiError> {
    let list = List::resolve(state, &args.client)?;
    let pid = list.identity.pid;
    let (page, rows) = list.items(ItemListSource::Shop)?;
    if page.revision != args.revision.get() {
        return Err(conflict(
            pid,
            "stale_dialog",
            "Read the current shop list again",
        ));
    }
    if args.name.trim().is_empty() || args.quantity == 0 {
        return Err(invalid(pid, "Supply an item name and a positive quantity"));
    }
    let mut matches = rows.iter().filter(|row| {
        row.name
            .as_ref()
            .is_some_and(|name| name.eq_ignore_ascii_case(&args.name))
    });
    let item = matches
        .clone()
        .find(|row| args.index.is_none_or(|index| index == row.index))
        .ok_or_else(|| invalid(pid, "No matching item on this shop page"))?;
    // Ordinary menus submit only the name. An index disambiguates duplicate
    // names only on extended menus, which submit a record ID and quantity.
    if matches.nth(1).is_some() && (args.index.is_none() || item.available_quantity.is_none()) {
        return Err(conflict(
            pid,
            "ambiguous_item_name",
            "Duplicate names require an extended item row and its original index",
        ));
    }
    if args.quantity > item.available_quantity.unwrap_or(1) {
        return Err(invalid(
            pid,
            "Quantity exceeds the amount available in one selection",
        ));
    }
    let unit_price = item
        .value
        .ok_or_else(|| conflict(pid, "price_unavailable", "The shop did not provide a price"))?;
    let total = u64::from(unit_price) * u64::from(args.quantity);
    if args.max_price.is_some_and(|limit| total > u64::from(limit)) {
        return Err(conflict(
            pid,
            "price_exceeded",
            "The total cost exceeds max_price",
        ));
    }
    let gold = balance(pid, &list.snapshot)?;
    if total > u64::from(gold) {
        return Err(conflict(
            pid,
            "insufficient_gold",
            "The purchase exceeds carried gold",
        ));
    }
    dialog::purchase(
        state,
        list.identity,
        &list.snapshot,
        item.index,
        args.quantity,
        total,
    )
    .await
}

fn balance(pid: u32, current: &ClientSnapshot) -> Result<u32, ApiError> {
    current.character.as_ref().map(|c| c.gold).ok_or_else(|| {
        conflict(
            pid,
            "client_state_unavailable",
            "Carried gold is unavailable",
        )
    })
}

#[derive(Serialize)]
pub(super) struct RepairQuote {
    observation: ObservationMetadata,
    revision: u32,
    npc_id: u32,
    npc: Option<String>,
    cost: u32,
    gold: u32,
    affordable: bool,
    shortfall: u32,
}

fn quoted_cost(page: &DialogState) -> Option<u32> {
    let DialogInteraction::Choices(choices) = &page.interaction else {
        return None;
    };
    if choices.len() != 2
        || !["Yes", "No"].iter().all(|label| {
            choices
                .iter()
                .any(|row| row.text.trim().eq_ignore_ascii_case(label))
        })
    {
        return None;
    }
    // Match the complete observed confirmation. Other services also quote gold.
    let words = page
        .content
        .as_deref()?
        .split_ascii_whitespace()
        .collect::<Vec<_>>();
    let [
        "I'll",
        "need",
        amount,
        "gold",
        "coins" | "coin",
        "to",
        "fix",
        "that.",
        "Ok?",
    ] = words.as_slice()
    else {
        return None;
    };
    if !amount.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    amount.parse().ok()
}

pub(super) fn quote(state: &ApiState, client: &str) -> Result<RepairQuote, ApiError> {
    let (identity, current) = snapshot::resolve(state, client)?;
    let pid = identity.pid;
    let page = ready(pid, &current)?;
    let cost = quoted_cost(page).ok_or_else(|| {
        conflict(
            pid,
            "repair_quote_unavailable",
            "Open a single-item repair confirmation with a recognized price first",
        )
    })?;
    let gold = balance(pid, &current)?;
    Ok(RepairQuote {
        observation: ObservationMetadata::from_model(pid, &current),
        revision: page.revision,
        npc_id: page.target.id,
        npc: page.speaker.name.clone(),
        cost,
        gold,
        affordable: gold >= cost,
        shortfall: cost.saturating_sub(gold),
    })
}
