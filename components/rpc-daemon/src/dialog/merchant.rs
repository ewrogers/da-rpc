//! Merchant pages share wire formats. Follow observed selections and their direct replies.

use darpc_model::{
    ClientSnapshot, DialogChoice, DialogInteraction, DialogKind, DialogSlot, DialogState,
    DialogSubmission, DialogUpdate, InventoryItem,
};
use rmcp::schemars;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(inline)]
pub(crate) enum Service {
    #[serde(alias = "Buy")]
    Buy,
    #[serde(alias = "Sell")]
    Sell,
    #[serde(alias = "Fix Item", alias = "repair")]
    FixItem,
    #[serde(alias = "Deposit Item")]
    DepositItem,
    #[serde(alias = "Withdraw Item")]
    WithdrawItem,
    #[serde(alias = "Deposit Money")]
    DepositMoney,
    #[serde(alias = "Withdraw Money")]
    WithdrawMoney,
}

impl Service {
    // Only menu entries that open a service. In particular, never select Fix All Items.
    pub(crate) fn from_label(text: &str) -> Option<Self> {
        [
            ("Buy", Self::Buy),
            ("Sell", Self::Sell),
            ("Fix Item", Self::FixItem),
            ("Deposit Item", Self::DepositItem),
            ("Withdraw Item", Self::WithdrawItem),
            ("Deposit Money", Self::DepositMoney),
            ("Withdraw Money", Self::WithdrawMoney),
        ]
        .into_iter()
        .find_map(|(label, service)| text.trim().eq_ignore_ascii_case(label).then_some(service))
    }

    pub(crate) fn matches(self, interaction: &DialogInteraction) -> bool {
        match self {
            Self::Buy | Self::WithdrawItem => matches!(interaction, DialogInteraction::Items(_)),
            Self::Sell | Self::FixItem | Self::DepositItem => {
                matches!(interaction, DialogInteraction::Inventory(_))
            }
            Self::DepositMoney | Self::WithdrawMoney => {
                matches!(interaction, DialogInteraction::Input(_))
            }
        }
    }

    pub(crate) fn quote_kind(self) -> Option<QuoteKind> {
        match self {
            Self::Sell => Some(QuoteKind::Sell),
            Self::FixItem => Some(QuoteKind::Repair),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum QuoteKind {
    Sell,
    Repair,
}

pub(crate) struct Quote {
    pub(crate) kind: QuoteKind,
    pub(crate) amount: u32,
    pub(crate) yes: u16,
    pub(crate) no: u16,
}

impl Quote {
    /// Match the entire single-item prompt and both answer labels. Other services
    /// also mention gold, and the client can reorder the answer rows.
    pub(crate) fn read(page: &DialogState) -> Option<Self> {
        if page.kind != DialogKind::Merchant || page.response_pending {
            return None;
        }
        let DialogInteraction::Choices(choices) = &page.interaction else {
            return None;
        };
        let answer = |label: &str| {
            choices
                .iter()
                .find(|row| row.text.trim().eq_ignore_ascii_case(label))
                .map(|row| row.index)
        };
        let (yes, no) = (answer("Yes")?, answer("No")?);
        if choices.len() != 2 || yes == no {
            return None;
        }
        let words = page
            .content
            .as_deref()?
            .split_ascii_whitespace()
            .collect::<Vec<_>>();
        let (kind, amount) = match words.as_slice() {
            [
                "I'll",
                "give",
                "you",
                amount,
                "coins" | "coin",
                "for",
                "that.",
                "Fair",
                "enough?",
            ] => (QuoteKind::Sell, amount),
            [
                "I'll",
                "need",
                amount,
                "gold",
                "coins" | "coin",
                "to",
                "fix",
                "that.",
                "Ok?",
            ] => (QuoteKind::Repair, amount),
            _ => return None,
        };
        if !amount.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        Some(Self {
            kind,
            amount: amount.parse().ok()?,
            yes,
            no,
        })
    }
}

pub(crate) fn slot_item(snapshot: &ClientSnapshot, slot: u8) -> Option<&InventoryItem> {
    if !(1..=darpc_protocol::MAX_ITEM_SLOT).contains(&slot) {
        return None;
    }
    let inventory = snapshot.character.as_ref()?.inventory.as_ref()?;
    let mut matches = inventory.iter().filter(|item| item.slot == slot);
    let item = matches.next()?;
    matches.next().is_none().then_some(item)
}

pub(crate) fn offered_item<'a>(
    snapshot: &'a ClientSnapshot,
    row: &DialogSlot,
) -> Option<&'a InventoryItem> {
    let item = slot_item(snapshot, row.slot)?;
    if row
        .name
        .as_ref()
        .is_some_and(|name| Some(name) != item.name.as_ref())
        || row.sprite.is_some_and(|sprite| sprite != item.sprite)
        || row.color.is_some_and(|color| color != item.dye_color)
    {
        return None;
    }
    Some(item)
}

/// The selected item is retained only from the inventory selection through its quote.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct MerchantContext {
    pub(crate) service: Service,
    item: Option<Arc<InventoryItem>>,
}

impl MerchantContext {
    fn new(service: Service) -> Self {
        Self {
            service,
            item: None,
        }
    }

    // Once the selected slot changes, a later identical-looking item cannot
    // restore the original quote's identity.
    pub(crate) fn inventory_matches(&self, current: &ClientSnapshot) -> bool {
        self.item
            .as_deref()
            .is_none_or(|item| slot_item(current, item.slot) == Some(item))
    }

    pub(crate) fn verified_item(
        &self,
        current: &ClientSnapshot,
        kind: QuoteKind,
    ) -> Option<&InventoryItem> {
        self.item
            .as_deref()
            .filter(|_| self.service.quote_kind() == Some(kind) && self.inventory_matches(current))
    }

    pub(crate) fn observe(
        previous: Option<Self>,
        snapshot: &ClientSnapshot,
        update: &DialogUpdate,
    ) -> Option<Self> {
        let page = snapshot.dialog.as_ref()?;
        if page.kind != DialogKind::Merchant || page.target.id == 0 {
            return None;
        }
        match update {
            DialogUpdate::Submitted {
                state,
                previous_revision,
                submission: DialogSubmission::Select { index, quantity },
            } if *previous_revision == page.revision
                && state.kind == DialogKind::Merchant
                && !page.response_pending
                && state.response_pending
                && state.target == page.target
                && state.interaction == page.interaction =>
            {
                Self::selected(previous, snapshot, page, *index, *quantity)
            }
            DialogUpdate::Changed(next)
                if page.response_pending
                    && next.kind == DialogKind::Merchant
                    && next.target == page.target
                    && !next.response_pending =>
            {
                let context = previous?;
                if context.service.matches(&next.interaction) {
                    return Some(Self::new(context.service));
                }
                let quote = Quote::read(next)?;
                (context.item.is_some() && context.service.quote_kind() == Some(quote.kind))
                    .then_some(context)
            }
            _ => None,
        }
    }

    fn selected(
        previous: Option<Self>,
        snapshot: &ClientSnapshot,
        page: &DialogState,
        index: u16,
        quantity: u8,
    ) -> Option<Self> {
        match &page.interaction {
            DialogInteraction::Choices(choices) if quantity == 1 => {
                let choice = unique_choice(choices, index)?;
                if let Some(service) = Service::from_label(&choice.text) {
                    return Some(Self::new(service));
                }
                // After Yes or No the NPC may return to the same inventory picker.
                let context = previous?;
                let quote = Quote::read(page)?;
                (context.service.quote_kind() == Some(quote.kind))
                    .then_some(Self::new(context.service))
            }
            DialogInteraction::Items(rows)
                if super::valid_item_selection(rows, index, quantity) =>
            {
                previous
            }
            DialogInteraction::Inventory(rows) if quantity == 1 => {
                let service = previous?.service;
                service.quote_kind()?;
                let mut matches = rows.iter().filter(|row| row.index == index);
                let item = offered_item(snapshot, matches.next()?)?;
                matches.next().is_none().then(|| Self {
                    service,
                    item: Some(Arc::new(item.clone())),
                })
            }
            _ => None,
        }
    }
}

fn unique_choice(choices: &[DialogChoice], index: u16) -> Option<&DialogChoice> {
    let mut rows = choices.iter().filter(|row| row.index == index);
    let choice = rows.next()?;
    rows.next().is_none().then_some(choice)
}
