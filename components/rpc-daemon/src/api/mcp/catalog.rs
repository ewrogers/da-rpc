//! Read the active merchant page. Only a reviewed Buy page can submit a purchase.

use super::{ApiError, ApiState, CommandStatus, dialog, snapshot};
use crate::{
    api::resolve_client,
    dialog::merchant::{MerchantContext, Service, offered_item},
    registry::ClientIdentity,
    state::{InventoryItem, ObservationMetadata},
};
use axum::http::StatusCode;
use darpc_model::{
    ClientLifecycle, ClientSnapshot, DialogInteraction, DialogItem, DialogKind, DialogSlot,
    DialogState,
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

pub(super) fn invalid(pid: u32, message: &str) -> ApiError {
    ApiError::new(
        StatusCode::BAD_REQUEST,
        "invalid_merchant_request",
        message,
        Some(pid),
    )
}

pub(super) fn conflict(pid: u32, code: &str, message: &str) -> ApiError {
    ApiError::new(StatusCode::CONFLICT, code, message, Some(pid))
}

pub(super) fn ready(pid: u32, current: &ClientSnapshot) -> Result<&DialogState, ApiError> {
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

pub(super) struct Merchant {
    pub(super) identity: ClientIdentity,
    pub(super) snapshot: Arc<ClientSnapshot>,
    pub(super) context: Option<MerchantContext>,
}

impl Merchant {
    pub(super) fn resolve(state: &ApiState, client: &str) -> Result<Self, ApiError> {
        let registry = state.snapshot();
        let client = resolve_client(&registry, client)?;
        Ok(Self {
            identity: snapshot::connected(client)?,
            snapshot: Arc::clone(snapshot::current(client)?),
            context: client.merchant.clone(),
        })
    }

    pub(super) fn page(&self, revision: NonZeroU32) -> Result<&DialogState, ApiError> {
        let page = ready(self.identity.pid, &self.snapshot)?;
        if page.revision != revision.get() {
            return Err(conflict(
                self.identity.pid,
                "stale_dialog",
                "Read the current merchant page again",
            ));
        }
        Ok(page)
    }

    pub(super) fn check_npc(
        &self,
        page: &DialogState,
        npc: Option<&dialog::ObjectTarget>,
    ) -> Result<(), ApiError> {
        if let Some(npc) = npc {
            if !npc.valid_speaker() {
                return Err(invalid(
                    self.identity.pid,
                    "Supply a positive NPC ID or nonblank speaker name",
                ));
            }
            if !npc.matches_speaker(page) {
                return Err(conflict(
                    self.identity.pid,
                    "wrong_merchant",
                    "The open page belongs to another NPC",
                ));
            }
        }
        Ok(())
    }

    fn items(&self, source: Service) -> Result<(&DialogState, &[DialogItem]), ApiError> {
        let pid = self.identity.pid;
        let page = ready(pid, &self.snapshot)?;
        if self
            .context
            .as_ref()
            .is_some_and(|context| context.service == source)
            && let DialogInteraction::Items(rows) = &page.interaction
        {
            return Ok((page, rows));
        }
        let message = match source {
            Service::Buy => "Open Buy and wait for the shop list",
            _ => "Open Withdraw Item and wait for the bank list",
        };
        Err(conflict(pid, "wrong_merchant_page", message))
    }
}

fn contains_name(name: Option<&str>, query: &str) -> bool {
    name.is_some_and(|name| {
        name.as_bytes()
            .windows(query.len())
            .any(|part| part.eq_ignore_ascii_case(query.as_bytes()))
    })
}

pub(super) fn browse(state: &ApiState, args: Browse, source: Service) -> Result<Catalog, ApiError> {
    let list = Merchant::resolve(state, &args.client)?;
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
            && !contains_name(row.name.as_deref(), query)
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
            price: if source == Service::Buy {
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

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct EligibleItems {
    client: String,
    /// Match a substring of the inventory name, ignoring ASCII case.
    #[schemars(length(min = 1, max = 255))]
    name: Option<String>,
    /// One-based inventory slot. Can be combined with name.
    #[schemars(range(min = 1, max = darpc_protocol::MAX_ITEM_SLOT))]
    slot: Option<u8>,
}

#[derive(Serialize)]
pub(super) struct EligibleList {
    observation: ObservationMetadata,
    revision: u32,
    npc_id: u32,
    npc: Option<String>,
    service: Service,
    total: usize,
    items: Vec<EligibleItem>,
}

#[derive(Serialize)]
pub(super) struct EligibleItem {
    index: u16,
    #[serde(flatten)]
    item: InventoryItem,
}

impl EligibleItem {
    pub(super) fn new(index: u16, item: &darpc_model::InventoryItem) -> Self {
        Self {
            index,
            item: InventoryItem::from(item),
        }
    }
}

// A missing or ambiguous slot invalidates the picker. An empty picker is valid.
pub(super) fn eligible_rows<'a>(
    current: &'a ClientSnapshot,
    rows: &[DialogSlot],
) -> Option<Vec<(u16, &'a darpc_model::InventoryItem)>> {
    if rows.len() > usize::from(darpc_protocol::MAX_ITEM_SLOT) {
        return None;
    }
    let mut verified = Vec::with_capacity(rows.len());
    for (i, row) in rows.iter().enumerate() {
        if rows[..i]
            .iter()
            .any(|other| other.index == row.index || other.slot == row.slot)
        {
            return None;
        }
        verified.push((row.index, offered_item(current, row)?));
    }
    Some(verified)
}

pub(super) fn eligible(state: &ApiState, args: EligibleItems) -> Result<EligibleList, ApiError> {
    let menu = Merchant::resolve(state, &args.client)?;
    let pid = menu.identity.pid;
    if args
        .name
        .as_ref()
        .is_some_and(|name| name.trim().is_empty() || name.len() > 255)
        || args
            .slot
            .is_some_and(|slot| darpc_protocol::ItemSlot::new(slot).is_none())
    {
        return Err(invalid(
            pid,
            "Use a valid inventory slot and a nonblank name up to 255 bytes",
        ));
    }
    let page = ready(pid, &menu.snapshot)?;
    let (Some(context), DialogInteraction::Inventory(rows)) = (&menu.context, &page.interaction)
    else {
        return Err(conflict(
            pid,
            "wrong_merchant_page",
            "Open Sell, Fix Item or Deposit Item and wait for the inventory picker",
        ));
    };
    let rows = eligible_rows(&menu.snapshot, rows).ok_or_else(|| {
        conflict(
            pid,
            "stale_item",
            "Reopen the inventory picker to verify the offered items",
        )
    })?;
    let items: Vec<_> = rows
        .into_iter()
        .filter(|(_, item)| {
            args.slot.is_none_or(|slot| item.slot == slot)
                && args
                    .name
                    .as_deref()
                    .is_none_or(|query| contains_name(item.name.as_deref(), query))
        })
        .map(|(index, item)| EligibleItem::new(index, item))
        .collect();
    Ok(EligibleList {
        observation: ObservationMetadata::from_model(pid, &menu.snapshot),
        revision: page.revision,
        npc_id: page.target.id,
        npc: page.speaker.name.clone(),
        service: context.service,
        total: items.len(),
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
    let list = Merchant::resolve(state, &args.client)?;
    let pid = list.identity.pid;
    let (page, rows) = list.items(Service::Buy)?;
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
    let gold = list
        .snapshot
        .character
        .as_ref()
        .ok_or_else(|| {
            conflict(
                pid,
                "client_state_unavailable",
                "Carried gold is unavailable",
            )
        })?
        .gold;
    if total > u64::from(gold) {
        return Err(conflict(
            pid,
            "insufficient_gold",
            "The purchase exceeds carried gold",
        ));
    }
    dialog::select_reviewed(
        state,
        list.identity,
        &list.snapshot,
        item.index,
        args.quantity,
        total,
        None,
    )
    .await
}
