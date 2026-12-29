//! Match the dialog and the service history from the same committed observation.

use super::{Condition, Outcome};
use crate::{
    api::mcp::quotes,
    commands::dialog::ObjectTarget,
    dialog::merchant::{MerchantContext, Quote, QuoteKind, Service},
};
use darpc_model::{ClientSnapshot, DialogInteraction, DialogKind};
use serde::Serialize;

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

impl Condition {
    pub(super) fn merchant_npc(&self) -> Option<&ObjectTarget> {
        match self {
            Self::MerchantServiceReady { npc, .. }
            | Self::SellQuoteReady { npc }
            | Self::RepairQuoteReady { npc }
            | Self::ShopItemAvailable { npc, .. } => npc.as_ref(),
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
