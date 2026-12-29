//! Recheck irreversible MCP transfers against a fresh observation of the same client.

use super::*;

#[derive(Clone, Copy)]
pub(crate) enum Asset<'a> {
    Item {
        slot: Option<u8>,
        name: Option<&'a str>,
        quantity: u32,
    },
    Gold(u32),
}

#[derive(Clone, Copy)]
pub(crate) enum Target<'a> {
    Tile(Destination),
    Object(&'a ObjectTarget),
}

// Object IDs and inventory slots can be reused. Compare their occupants too,
// without invalidating a transfer just because the recipient turned or moved.
#[derive(PartialEq)]
enum Recipient<'a> {
    Player(&'a str),
    Creature(CreatureKind, Option<u16>, Option<&'a str>),
}

#[derive(PartialEq)]
struct Plan<'a> {
    command: ProtocolKind,
    character: (u32, &'a str),
    map_id: u32,
    item: Option<&'a InventoryItem>,
    recipient: Option<Recipient<'a>>,
}

fn recipient<'a>(
    pid: u32,
    snapshot: &'a GameSnapshot,
    character: (u32, &str),
    target: &ObjectTarget,
) -> Result<(TransferTarget, Recipient<'a>), ApiError> {
    if matches!(target, ObjectTarget::Name(name) if name.trim().is_empty()) {
        return Err(bad_request(pid, "target name must not be blank"));
    }
    let objects = snapshot
        .objects
        .as_deref()
        .ok_or_else(|| conflict(pid, "visible objects are unavailable"))?;
    let mut candidates = objects.iter().filter(|object| match target {
        ObjectTarget::Id(id) => object.id() == *id,
        ObjectTarget::Name(name) => {
            matches_name(object, name, true) || matches_name(object, name, false)
        }
    });
    let object = candidates
        .next()
        .ok_or_else(|| bad_request(pid, "target is not visible"))?;
    if candidates.next().is_some() {
        return Err(bad_request(pid, "ambiguous target, use a unique object ID"));
    }
    let id = NonZeroU32::new(object.id())
        .filter(|id| id.get() != character.0)
        .ok_or_else(|| bad_request(pid, "target must be another visible character or creature"))?;
    let recipient = match object {
        WorldObject::Player {
            name: Some(name), ..
        } if !name.trim().is_empty() && !name.eq_ignore_ascii_case(character.1) => {
            Recipient::Player(name)
        }
        WorldObject::Creature {
            kind, sprite, name, ..
        } => Recipient::Creature(*kind, *sprite, name.as_deref()),
        _ => {
            return Err(bad_request(
                pid,
                "target must be another named player, a monster or an NPC",
            ));
        }
    };
    Ok((TransferTarget::Object(id), recipient))
}

fn plan<'a>(
    pid: u32,
    snapshot: &'a GameSnapshot,
    asset: Asset<'_>,
    target: Target<'_>,
) -> Result<Plan<'a>, ApiError> {
    if snapshot.exchange.is_some() {
        return Err(conflict(
            pid,
            "finish the open exchange before transferring items or gold",
        ));
    }
    let owner = snapshot
        .character
        .as_ref()
        .ok_or_else(|| conflict(pid, "character is unavailable"))?;
    let character = owner
        .id
        .zip(owner.name.as_deref())
        .filter(|(id, name)| *id != 0 && !name.trim().is_empty())
        .ok_or_else(|| conflict(pid, "character identity is unavailable"))?;
    let map_id = owner
        .location
        .as_ref()
        .ok_or_else(|| conflict(pid, "map is unavailable"))?
        .id;
    let (target, recipient) = match target {
        Target::Tile(destination) => {
            validate_destination(pid, snapshot, destination)?;
            (
                TransferTarget::Tile(TilePosition {
                    x: destination.x,
                    y: destination.y,
                }),
                None,
            )
        }
        Target::Object(selector) => {
            let (target, who) = recipient(pid, snapshot, character, selector)?;
            (target, Some(who))
        }
    };
    let (command, item) = match asset {
        Asset::Item {
            slot,
            name,
            quantity,
        } => {
            if name.is_some_and(|n| n.trim().is_empty()) {
                return Err(bad_request(pid, "item name must not be blank"));
            }
            let item = resolve_item(pid, snapshot, slot, name)?;
            if let Some(name) = name
                && owner.inventory.iter().flatten().any(|other| {
                    other.slot != item.slot
                        && other
                            .name
                            .as_deref()
                            .is_some_and(|n| n.eq_ignore_ascii_case(name))
                })
            {
                return Err(bad_request(pid, "ambiguous item name, use a slot"));
            }
            validate_item_quantity(pid, item, quantity)?;
            if matches!(recipient, Some(Recipient::Player(_))) && quantity > u32::from(u8::MAX) {
                return Err(bad_request(
                    pid,
                    "player exchange quantity cannot exceed 255",
                ));
            }
            let transfer = ItemTransfer {
                slot: item_slot(pid, item.slot)?,
                quantity,
                target,
            };
            let command = match target {
                TransferTarget::Tile(_) => ProtocolKind::DropItem(transfer),
                TransferTarget::Object(_) => ProtocolKind::GiveItem(transfer),
            };
            (command, Some(item))
        }
        Asset::Gold(amount) => {
            validate_gold_amount(pid, snapshot, amount)?;
            let transfer = GoldTransfer { amount, target };
            let command = match target {
                TransferTarget::Tile(_) => ProtocolKind::DropGold(transfer),
                TransferTarget::Object(_) => ProtocolKind::GiveGold(transfer),
            };
            (command, None)
        }
    };
    Ok(Plan {
        command,
        character,
        map_id,
        item,
        recipient,
    })
}

pub(crate) async fn submit(
    state: &ApiState,
    client: &str,
    asset: Asset<'_>,
    target: Target<'_>,
) -> Result<CommandStatus, ApiError> {
    let (pid, identity, initial) = action_client(state, client)?;
    // A give to a player uses the same command as an initial exchange offer.
    let _guard = state.begin_exchange_change(identity)?;
    let intended = plan(pid, &initial, asset, target)?;
    let current = snapshot_for(state, identity, SnapshotFreshness::Fresh).await?;
    if current.lifecycle != ClientLifecycle::InGame
        || current.world_generation != initial.world_generation
        || plan(pid, &current, asset, target)? != intended
    {
        return Err(conflict(
            pid,
            "character, map, item or recipient changed before transfer",
        ));
    }
    execute_action(state, pid, identity, intended.command).await
}
