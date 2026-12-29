//! MCP actions pin the reviewed exchange and recheck the live client before submission.

use super::*;
use crate::exchange::ExchangeState as ReviewedExchange;
use darpc_protocol::{GoldTransfer, ItemTransfer, TransferTarget};

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
#[schemars(inline)]
pub(crate) enum Offer {
    Item(AddExchangeItemOptions),
    Gold {
        #[schemars(range(min = 1))]
        gold: u32,
    },
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(inline)]
pub(crate) enum Response {
    Accept {
        /// Entire exchange object reviewed from get_exchange, including both offers.
        expected: ReviewedExchange,
    },
    Cancel {
        exchange_id: u32,
        partner: String,
    },
}

#[derive(PartialEq)]
struct Plan<'a> {
    command: ProtocolKind,
    // The wire commands carry only the slot and object ID. Both can be reused.
    item: Option<&'a InventoryItem>,
    player: Option<&'a str>,
}

async fn checked(
    state: &ApiState,
    client: &str,
    plan: impl for<'a> Fn(u32, &'a GameSnapshot) -> Result<Plan<'a>, ApiError>,
) -> Result<CommandStatus, ApiError> {
    let (pid, identity, initial) = action_client(state, client)?;
    let _guard = state.begin_exchange_change(identity)?;
    let before = character(pid, &initial)?;
    let intended = plan(pid, &initial)?;
    let current = snapshot_for(state, identity, SnapshotFreshness::Fresh).await?;
    if current.lifecycle != ClientLifecycle::InGame
        || current.world_generation != initial.world_generation
        || character(pid, &current)? != before
        || plan(pid, &current)? != intended
    {
        return Err(conflict(
            pid,
            "character, player or item changed before submission",
        ));
    }
    execute_action(state, pid, identity, intended.command).await
}

fn character(pid: u32, snapshot: &GameSnapshot) -> Result<(u32, &str), ApiError> {
    snapshot
        .character
        .as_ref()
        .and_then(|c| c.id.zip(c.name.as_deref()))
        .filter(|(id, name)| *id != 0 && !name.trim().is_empty())
        .ok_or_else(|| conflict(pid, "character identity is unavailable"))
}

fn visible_player<'a>(
    pid: u32,
    snapshot: &'a GameSnapshot,
    target: &dialog::ObjectTarget,
) -> Result<(TransferTarget, &'a str), ApiError> {
    let (my_id, my_name) = character(pid, snapshot)?;
    let objects = snapshot
        .objects
        .as_deref()
        .ok_or_else(|| conflict(pid, "visible player state is unavailable"))?;
    let mut matches = objects.iter().filter_map(|object| {
        let WorldObject::Player {
            id,
            name: Some(name),
            ..
        } = object
        else {
            return None;
        };
        let selected = match target {
            dialog::ObjectTarget::Name(wanted) => wanted.eq_ignore_ascii_case(name),
            dialog::ObjectTarget::Id(wanted) => wanted == id,
        };
        selected.then_some((*id, name.as_str()))
    });
    let (id, name) = matches
        .next()
        .ok_or_else(|| bad_exchange_request(pid, "target must be a visible named player"))?;
    if matches.next().is_some() {
        return Err(bad_exchange_request(
            pid,
            "ambiguous player, use a unique object ID",
        ));
    }
    if id == my_id || my_name.eq_ignore_ascii_case(name) || name.trim().is_empty() {
        return Err(bad_exchange_request(
            pid,
            "target must be another named player",
        ));
    }
    let id = NonZeroU32::new(id).ok_or_else(|| bad_exchange_request(pid, "invalid player ID"))?;
    Ok((TransferTarget::Object(id), name))
}

pub(crate) async fn start(
    state: &ApiState,
    client: &str,
    target: &dialog::ObjectTarget,
    offer: &Offer,
) -> Result<CommandStatus, ApiError> {
    checked(state, client, |pid, snapshot| {
        if snapshot.exchange.is_some() {
            return Err(conflict(pid, "a player exchange is already open"));
        }
        let (target, name) = visible_player(pid, snapshot, target)?;
        let (command, item) = match offer {
            Offer::Item(request) => {
                let (slot, quantity, item) = offered_item(pid, snapshot, request, None)?;
                (
                    ProtocolKind::GiveItem(ItemTransfer {
                        slot,
                        quantity: quantity.into(),
                        target,
                    }),
                    Some(item),
                )
            }
            Offer::Gold { gold } => {
                validate_gold(pid, snapshot, *gold, None)?;
                (
                    ProtocolKind::GiveGold(GoldTransfer {
                        amount: *gold,
                        target,
                    }),
                    None,
                )
            }
        };
        Ok(Plan {
            command,
            item,
            player: Some(name),
        })
    })
    .await
}

fn verify_partner(
    pid: u32,
    exchange: &darpc_model::ExchangeState,
    id: u32,
    partner: &str,
) -> Result<(), ApiError> {
    if exchange.id != id
        || partner.trim().is_empty()
        || !exchange.partner.eq_ignore_ascii_case(partner)
    {
        return Err(conflict(
            pid,
            "exchange ID or partner changed. Read get_exchange again",
        ));
    }
    Ok(())
}

pub(crate) async fn add(
    state: &ApiState,
    client: &str,
    exchange_id: u32,
    partner: &str,
    offer: &Offer,
) -> Result<CommandStatus, ApiError> {
    checked(state, client, |pid, snapshot| {
        let exchange = editable_exchange(pid, snapshot)?;
        verify_partner(pid, exchange, exchange_id, partner)?;
        let (command, item) = match offer {
            Offer::Item(request) => {
                let (slot, quantity, item) = offered_item(pid, snapshot, request, Some(exchange))?;
                (ExchangeCommand::AddItem { slot, quantity }, Some(item))
            }
            Offer::Gold { gold } => {
                validate_gold(pid, snapshot, *gold, Some(exchange))?;
                (ExchangeCommand::SetGold(*gold), None)
            }
        };
        Ok(Plan {
            command: ProtocolKind::Exchange(command),
            item,
            player: None,
        })
    })
    .await
}

pub(crate) async fn respond(
    state: &ApiState,
    client: &str,
    response: &Response,
) -> Result<CommandStatus, ApiError> {
    checked(state, client, |pid, snapshot| {
        let exchange = active_exchange(pid, snapshot)?;
        let command = match response {
            Response::Accept { expected } => {
                if exchange.local.accepted {
                    return Err(conflict(pid, "the local player already accepted"));
                }
                if exchange.partner.trim().is_empty()
                    || expected != &ReviewedExchange::from(exchange)
                {
                    return Err(conflict(
                        pid,
                        "exchange differs from the reviewed offer. Read get_exchange again",
                    ));
                }
                ExchangeCommand::Accept
            }
            Response::Cancel {
                exchange_id,
                partner,
            } => {
                verify_partner(pid, exchange, *exchange_id, partner)?;
                ExchangeCommand::Cancel
            }
        };
        Ok(Plan {
            command: ProtocolKind::Exchange(command),
            item: None,
            player: None,
        })
    })
    .await
}
