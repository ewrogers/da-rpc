//! Retained exchange state answers initial reads. Ordered updates preserve both terminal outcomes.

use super::{Condition, ExchangeParty, ExchangeState, Outcome};
use crate::exchange::ExchangeItem;
use darpc_model::{ExchangeState as State, ExchangeUpdate};
use rmcp::schemars;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(inline)]
pub(super) struct Filter {
    /// Match a specific exchange.id from get_exchange.
    exchange_id: Option<u32>,
    /// Exact partner name, ignoring ASCII case.
    #[schemars(length(min = 1, max = darpc_protocol::MAX_EXCHANGE_NAME_LEN))]
    partner: Option<String>,
}

impl Filter {
    pub(super) fn valid(&self) -> bool {
        self.partner.as_ref().is_none_or(|name| {
            !name.trim().is_empty() && name.len() <= darpc_protocol::MAX_EXCHANGE_NAME_LEN
        })
    }

    fn matches(&self, state: &State) -> bool {
        self.exchange_id.is_none_or(|id| id == state.id)
            && self
                .partner
                .as_ref()
                .is_none_or(|name| name.eq_ignore_ascii_case(&state.partner))
    }
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(inline)]
pub(super) struct PartyFilter {
    /// Omit to match either side.
    party: Option<ExchangeParty>,
    #[serde(flatten)]
    pub(super) filter: Filter,
}

impl PartyFilter {
    fn matches(&self, state: &State, party: ExchangeParty) -> bool {
        self.party.is_none_or(|wanted| wanted == party) && self.filter.matches(state)
    }
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Change {
    Item(ExchangeItem),
    Gold(u32),
}

pub(super) fn initial(condition: &Condition, state: &State) -> Option<Outcome> {
    match condition {
        Condition::ExchangeOpened(filter) if filter.matches(state) => {
            Some(Outcome::ExchangeOpened {
                exchange: state.into(),
            })
        }
        Condition::ExchangeAccepted(filter) => [
            (ExchangeParty::Local, state.local.accepted),
            (ExchangeParty::Other, state.other.accepted),
        ]
        .into_iter()
        .find(|&(party, accepted)| accepted && filter.matches(state, party))
        .map(|(party, _)| Outcome::ExchangeAccepted {
            exchange: state.into(),
            party,
        }),
        _ => None,
    }
}

pub(super) fn event(condition: &Condition, update: ExchangeUpdate) -> Option<Outcome> {
    let state = update.state();
    match (condition, &update) {
        (Condition::ExchangeOpened(_), ExchangeUpdate::Opened(_)) => initial(condition, state),
        (
            Condition::ExchangeOfferChanged(filter),
            ExchangeUpdate::ItemAdded { party, item, .. },
        ) if filter.matches(state, (*party).into()) => Some(Outcome::ExchangeOfferChanged {
            exchange: ExchangeState::from(state),
            party: (*party).into(),
            change: Change::Item(item.into()),
        }),
        (
            Condition::ExchangeOfferChanged(filter),
            ExchangeUpdate::GoldChanged { party, gold, .. },
        ) if filter.matches(state, (*party).into()) => Some(Outcome::ExchangeOfferChanged {
            exchange: state.into(),
            party: (*party).into(),
            change: Change::Gold(*gold),
        }),
        (Condition::ExchangeAccepted(filter), ExchangeUpdate::Accepted { party, .. })
            if filter.matches(state, (*party).into()) =>
        {
            Some(Outcome::ExchangeAccepted {
                exchange: state.into(),
                party: (*party).into(),
            })
        }
        (Condition::ExchangeCompleted(filter), ExchangeUpdate::Completed { message, .. })
            if filter.matches(state) =>
        {
            Some(Outcome::ExchangeCompleted {
                exchange: state.into(),
                message: message.clone(),
            })
        }
        (Condition::ExchangeCancelled(filter), ExchangeUpdate::Cancelled { message, .. })
            if filter.matches(state) =>
        {
            Some(Outcome::ExchangeCancelled {
                exchange: state.into(),
                message: message.clone(),
            })
        }
        _ => None,
    }
}
