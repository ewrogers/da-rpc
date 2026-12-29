//! One revision-bound menu selection per action. Only an explicit acceptance
//! can approve a recognized quote for a previously observed inventory item.

use super::{
    ApiError, ApiState, CommandStatus, ItemSelector,
    catalog::{Merchant, conflict, invalid, ready},
    dialog::{self, ObjectTarget},
};
use crate::{
    dialog::merchant::{MerchantContext, Quote, QuoteKind, Service, offered_item},
    state::{InventoryItem, ObservationMetadata},
};
use darpc_model::{ClientSnapshot, DialogInteraction, DialogState};
use rmcp::schemars;
use serde::{Deserialize, Deserializer, Serialize};
use std::num::NonZeroU32;

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct OpenService {
    client: String,
    /// Current merchant menu revision from get_dialog.
    revision: NonZeroU32,
    /// Optional NPC object ID or exact speaker name, ignoring ASCII case.
    npc: Option<ObjectTarget>,
    service: Service,
}

pub(super) async fn open(state: &ApiState, args: OpenService) -> Result<CommandStatus, ApiError> {
    let menu = Merchant::resolve(state, &args.client)?;
    let pid = menu.identity.pid;
    let page = menu.page(args.revision)?;
    if let Some(npc) = args.npc {
        if !npc.valid_speaker() {
            return Err(invalid(
                pid,
                "Supply a positive NPC ID or nonblank speaker name",
            ));
        }
        if !npc.matches_speaker(page) {
            return Err(conflict(
                pid,
                "wrong_merchant",
                "The open page belongs to another NPC",
            ));
        }
    }
    let unavailable = || {
        conflict(
            pid,
            "service_unavailable",
            "Open a merchant menu that offers the requested service",
        )
    };
    let DialogInteraction::Choices(rows) = &page.interaction else {
        return Err(unavailable());
    };
    let mut choices = rows
        .iter()
        .filter(|row| Service::from_label(&row.text) == Some(args.service));
    let choice = choices.next().ok_or_else(unavailable)?;
    if choices.next().is_some() || rows.iter().filter(|row| row.index == choice.index).count() != 1
    {
        return Err(conflict(
            pid,
            "ambiguous_service",
            "The menu does not identify a unique service row",
        ));
    }
    dialog::select_reviewed(
        state,
        menu.identity,
        &menu.snapshot,
        choice.index,
        1,
        0,
        None,
    )
    .await
}

#[derive(Deserialize, schemars::JsonSchema)]
#[schemars(extend("unevaluatedProperties" = false))]
pub(super) struct RequestQuote {
    client: String,
    /// Current Sell or Fix Item inventory picker revision.
    revision: NonZeroU32,
    #[serde(flatten)]
    item: ItemSelector,
}

pub(super) async fn request(
    state: &ApiState,
    args: RequestQuote,
) -> Result<CommandStatus, ApiError> {
    let menu = Merchant::resolve(state, &args.client)?;
    let pid = menu.identity.pid;
    let page = menu.page(args.revision)?;
    let wrong_page = || {
        conflict(
            pid,
            "wrong_merchant_page",
            "Open Sell or Fix Item and wait for the inventory picker",
        )
    };
    let DialogInteraction::Inventory(rows) = &page.interaction else {
        return Err(wrong_page());
    };
    if menu
        .context
        .as_ref()
        .and_then(|c| c.service.quote_kind())
        .is_none()
    {
        return Err(wrong_page());
    }
    let (slot, name) = args.item.parts();
    if slot.is_some_and(|n| !(1..=darpc_protocol::MAX_ITEM_SLOT).contains(&n))
        || name.is_some_and(|s| s.trim().is_empty())
    {
        return Err(invalid(
            pid,
            "Use a valid inventory slot or a nonblank item name",
        ));
    }
    let mut selected = None;
    for row in rows {
        if slot.is_some_and(|wanted| wanted != row.slot) {
            continue;
        }
        let item = offered_item(&menu.snapshot, row).ok_or_else(|| {
            conflict(
                pid,
                "stale_item",
                "The offered inventory slot is missing or ambiguous",
            )
        })?;
        if let Some(wanted) = name {
            let actual = item.name.as_deref().ok_or_else(|| {
                conflict(
                    pid,
                    "item_name_unavailable",
                    "Select an unnamed inventory item by slot",
                )
            })?;
            if !wanted.eq_ignore_ascii_case(actual) {
                continue;
            }
        }
        if selected.is_some() || rows.iter().filter(|other| other.index == row.index).count() != 1 {
            return Err(conflict(
                pid,
                "ambiguous_item",
                "Select a unique offered inventory slot",
            ));
        }
        selected = Some((row.index, item));
    }
    let (index, item) = selected.ok_or_else(|| {
        conflict(
            pid,
            "item_not_offered",
            "The merchant did not list this inventory item",
        )
    })?;
    dialog::select_reviewed(
        state,
        menu.identity,
        &menu.snapshot,
        index,
        1,
        0,
        Some(item),
    )
    .await
}

#[derive(Serialize)]
pub(super) struct QuoteView {
    observation: ObservationMetadata,
    revision: u32,
    #[serde(flatten)]
    details: Details,
}

#[derive(Serialize)]
pub(super) struct Details {
    npc_id: u32,
    npc: Option<String>,
    item: Option<InventoryItem>,
    gold: u32,
    #[serde(flatten)]
    terms: Terms,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Terms {
    Sell {
        price: u32,
    },
    Repair {
        cost: u32,
        affordable: bool,
        shortfall: u32,
    },
}

pub(super) fn details(
    current: &ClientSnapshot,
    context: Option<&MerchantContext>,
    page: &DialogState,
    quote: &Quote,
) -> Option<Details> {
    let gold = current.character.as_ref()?.gold;
    let item = context
        .and_then(|c| c.verified_item(current, quote.kind))
        .map(InventoryItem::from);
    let terms = match quote.kind {
        QuoteKind::Sell => Terms::Sell {
            price: quote.amount,
        },
        QuoteKind::Repair => Terms::Repair {
            cost: quote.amount,
            affordable: gold >= quote.amount,
            shortfall: quote.amount.saturating_sub(gold),
        },
    };
    Some(Details {
        npc_id: page.target.id,
        npc: page.speaker.name.clone(),
        item,
        gold,
        terms,
    })
}

pub(super) fn read(state: &ApiState, client: &str, kind: QuoteKind) -> Result<QuoteView, ApiError> {
    let menu = Merchant::resolve(state, client)?;
    let pid = menu.identity.pid;
    let page = ready(pid, &menu.snapshot)?;
    let quote = Quote::read(page)
        .filter(|q| q.kind == kind)
        .ok_or_else(|| {
            let code = match kind {
                QuoteKind::Sell => "sell_quote_unavailable",
                QuoteKind::Repair => "repair_quote_unavailable",
            };
            conflict(
                pid,
                code,
                "Open the requested single-item confirmation with a recognized price first",
            )
        })?;
    Ok(QuoteView {
        observation: ObservationMetadata::from_model(pid, &menu.snapshot),
        revision: page.revision,
        details: details(&menu.snapshot, menu.context.as_ref(), page, &quote).ok_or_else(|| {
            conflict(
                pid,
                "client_state_unavailable",
                "Carried gold is unavailable",
            )
        })?,
    })
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(inline)]
enum Answer {
    Accept,
    Decline,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(extend(
    "not" = {"required":["min_price","max_price"]},
    "if" = {"properties":{"action":{"const":"decline"}}},
    "then" = {"not":{"anyOf":[{"required":["min_price"]},{"required":["max_price"]}]}}
))]
pub(super) struct RespondToQuote {
    client: String,
    /// Current revision from get_sell_quote or get_repair_quote.
    revision: NonZeroU32,
    action: Answer,
    /// Minimum acceptable sale proceeds in gold. Only for accepting a sale.
    #[serde(default, deserialize_with = "price_limit")]
    #[schemars(with = "u32")]
    min_price: Option<u32>,
    /// Maximum repair cost in gold. Only for accepting a repair.
    #[serde(default, deserialize_with = "price_limit")]
    #[schemars(with = "u32")]
    max_price: Option<u32>,
}

// An explicit null must not silently remove a caller's price limit.
fn price_limit<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<u32>, D::Error> {
    u32::deserialize(deserializer).map(Some)
}

pub(super) async fn respond(
    state: &ApiState,
    args: RespondToQuote,
) -> Result<CommandStatus, ApiError> {
    let menu = Merchant::resolve(state, &args.client)?;
    let pid = menu.identity.pid;
    let page = menu.page(args.revision)?;
    let quote = Quote::read(page).ok_or_else(|| {
        conflict(
            pid,
            "quote_unavailable",
            "No recognized single-item sale or repair confirmation",
        )
    })?;
    if matches!(args.action, Answer::Decline) {
        if args.min_price.is_some() || args.max_price.is_some() {
            return Err(invalid(pid, "Declining a quote takes no price limits"));
        }
        return dialog::select_reviewed(state, menu.identity, &menu.snapshot, quote.no, 1, 0, None)
            .await;
    }
    let cost = match quote.kind {
        QuoteKind::Sell => {
            if args.max_price.is_some() {
                return Err(invalid(pid, "A sale only accepts min_price"));
            }
            if args.min_price.is_some_and(|limit| quote.amount < limit) {
                return Err(conflict(
                    pid,
                    "price_too_low",
                    "The offer is below min_price",
                ));
            }
            0
        }
        QuoteKind::Repair => {
            if args.min_price.is_some() {
                return Err(invalid(pid, "A repair only accepts max_price"));
            }
            if args.max_price.is_some_and(|limit| quote.amount > limit) {
                return Err(conflict(
                    pid,
                    "price_exceeded",
                    "The repair exceeds max_price",
                ));
            }
            if menu
                .snapshot
                .character
                .as_ref()
                .is_none_or(|c| c.gold < quote.amount)
            {
                return Err(conflict(
                    pid,
                    "insufficient_gold",
                    "The repair exceeds carried gold",
                ));
            }
            u64::from(quote.amount)
        }
    };
    let item = menu
        .context
        .as_ref()
        .and_then(|c| c.verified_item(&menu.snapshot, quote.kind))
        .ok_or_else(|| {
            conflict(
                pid,
                "unverified_quote",
                "Request a new quote for the current inventory item",
            )
        })?;
    dialog::select_reviewed(
        state,
        menu.identity,
        &menu.snapshot,
        quote.yes,
        1,
        cost,
        Some(item),
    )
    .await
}
