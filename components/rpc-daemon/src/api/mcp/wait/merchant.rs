//! Match the dialog and the service history from the same committed observation.

use super::{Condition, ItemSelector, Outcome, items};
use crate::{
    api::mcp::{catalog, quotes},
    commands::dialog::ObjectTarget,
    dialog::merchant::{MerchantContext, Quote, QuoteKind, Service},
};
use darpc_model::{ClientSnapshot, DialogInteraction, DialogKind};
use rmcp::schemars;
use serde::{Deserialize, Serialize};

#[derive(Serialize)]
pub(super) struct ServiceReady {
    dialog_revision: u32,
    npc_id: u32,
    npc: Option<String>,
    service: Service,
}

#[derive(Serialize)]
pub(super) struct QuoteReady {
    dialog_revision: u32,
    #[serde(flatten)]
    details: quotes::Details,
}

#[derive(Serialize)]
pub(super) struct AvailableItem {
    dialog_revision: u32,
    npc_id: u32,
    npc: Option<String>,
    index: u16,
    name: String,
    price: u32,
    available_quantity: Option<u8>,
}

#[derive(Serialize)]
pub(super) struct StoredItem {
    dialog_revision: u32,
    npc_id: u32,
    npc: Option<String>,
    index: u16,
    name: String,
    available_quantity: Option<u8>,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[schemars(extend("unevaluatedProperties" = false))]
pub(super) struct EligibleFilter {
    npc: Option<ObjectTarget>,
    /// Limit to sell, fix_item or deposit_item.
    #[schemars(extend("enum" = ["sell", "fix_item", "deposit_item", null]))]
    service: Option<Service>,
    #[serde(flatten)]
    item: ItemSelector,
}

impl EligibleFilter {
    pub(super) fn validate(&self) -> Result<(), &'static str> {
        if !matches!(
            self.service,
            None | Some(Service::Sell | Service::FixItem | Service::DepositItem)
        ) {
            return Err("Choose sell, fix_item or deposit_item");
        }
        items::validate_quantity(&self.item, None)
    }
}

#[derive(Serialize)]
pub(super) struct EligibleMatch {
    #[serde(flatten)]
    page: ServiceReady,
    #[serde(flatten)]
    row: catalog::EligibleItem,
}

impl Condition {
    pub(super) fn merchant_npc(&self) -> Option<&ObjectTarget> {
        match self {
            Self::MerchantServiceReady { npc, .. }
            | Self::SellQuoteReady { npc }
            | Self::RepairQuoteReady { npc }
            | Self::ShopItemAvailable { npc, .. }
            | Self::BankItemAvailable { npc, .. } => npc.as_ref(),
            Self::MerchantItemEligible(filter) => filter.npc.as_ref(),
            _ => None,
        }
    }

    pub(super) fn merchant_outcome(
        &self,
        current: &ClientSnapshot,
        context: Option<&MerchantContext>,
    ) -> Option<Outcome> {
        let page = current.dialog.as_ref()?;
        if page.kind != DialogKind::Merchant
            || page.response_pending
            || self
                .merchant_npc()
                .is_some_and(|npc| !npc.matches_speaker(page))
        {
            return None;
        }
        match self {
            Self::MerchantServiceReady { service, .. } => {
                let active = context?.service;
                if service.is_some_and(|wanted| wanted != active)
                    || !active.matches(&page.interaction)
                {
                    return None;
                }
                Some(Outcome::MerchantServiceReady(ServiceReady {
                    dialog_revision: page.revision,
                    npc_id: page.target.id,
                    npc: page.speaker.name.clone(),
                    service: active,
                }))
            }
            Self::SellQuoteReady { .. } | Self::RepairQuoteReady { .. } => {
                let quote = Quote::read(page)?;
                let ready = QuoteReady {
                    dialog_revision: page.revision,
                    details: quotes::details(current, context, page, &quote)?,
                };
                match (self, quote.kind) {
                    (Self::SellQuoteReady { .. }, QuoteKind::Sell) => {
                        Some(Outcome::SellQuoteReady(ready))
                    }
                    (Self::RepairQuoteReady { .. }, QuoteKind::Repair) => {
                        Some(Outcome::RepairQuoteReady(ready))
                    }
                    _ => None,
                }
            }
            Self::BankItemAvailable {
                name, min_quantity, ..
            } if context?.service == Service::WithdrawItem => {
                let DialogInteraction::Items(rows) = &page.interaction else {
                    return None;
                };
                let row = rows.iter().find(|row| {
                    row.name
                        .as_deref()
                        .is_some_and(|n| n.eq_ignore_ascii_case(name))
                        && match row.available_quantity {
                            Some(quantity) => quantity >= min_quantity.unwrap_or(1),
                            None => min_quantity.is_none(),
                        }
                })?;
                Some(Outcome::BankItemAvailable(StoredItem {
                    dialog_revision: page.revision,
                    npc_id: page.target.id,
                    npc: page.speaker.name.clone(),
                    index: row.index,
                    name: row.name.clone()?,
                    available_quantity: row.available_quantity,
                }))
            }
            Self::MerchantItemEligible(filter) => {
                let service = context?.service;
                let DialogInteraction::Inventory(rows) = &page.interaction else {
                    return None;
                };
                if filter.service.is_some_and(|wanted| wanted != service) {
                    return None;
                }
                let (index, item) =
                    catalog::eligible_rows(current, rows)?
                        .into_iter()
                        .find(|(_, item)| match &filter.item {
                            ItemSelector::Slot { slot } => item.slot == *slot,
                            ItemSelector::Name { name } => item
                                .name
                                .as_deref()
                                .is_some_and(|n| n.eq_ignore_ascii_case(name)),
                        })?;
                Some(Outcome::MerchantItemEligible(EligibleMatch {
                    page: ServiceReady {
                        dialog_revision: page.revision,
                        npc_id: page.target.id,
                        npc: page.speaker.name.clone(),
                        service,
                    },
                    row: catalog::EligibleItem::new(index, item),
                }))
            }
            Self::ShopItemAvailable {
                name, max_price, ..
            } if context?.service == Service::Buy => {
                let DialogInteraction::Items(rows) = &page.interaction else {
                    return None;
                };
                let row = rows.iter().find(|row| {
                    row.available_quantity != Some(0)
                        && row
                            .name
                            .as_deref()
                            .is_some_and(|n| n.eq_ignore_ascii_case(name))
                        && row
                            .value
                            .is_some_and(|price| max_price.is_none_or(|cap| price <= cap))
                })?;
                Some(Outcome::ShopItemAvailable(AvailableItem {
                    dialog_revision: page.revision,
                    npc_id: page.target.id,
                    npc: page.speaker.name.clone(),
                    index: row.index,
                    name: row.name.clone()?,
                    price: row.value?,
                    available_quantity: row.available_quantity,
                }))
            }
            _ => None,
        }
    }
}
