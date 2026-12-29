//! Inventory selection and observed changes to worn equipment.

use crate::commands::interaction::{ObjectTarget, transfer::Asset};
use darpc_model::{EquipmentItem, EquipmentSlot, InventoryItem};
use rmcp::schemars;
use serde::Deserialize;

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
#[schemars(extend("not" = {"required": ["slot", "name"]}))]
pub(super) enum ItemSelector {
    Slot {
        /// One-based inventory slot from get_inventory.
        #[schemars(range(min = 1, max = darpc_protocol::MAX_ITEM_SLOT))]
        slot: u8,
    },
    Name {
        /// Exact inventory name, ignoring ASCII case.
        #[schemars(length(min = 1))]
        name: String,
    },
}

impl ItemSelector {
    pub(super) fn parts(&self) -> (Option<u8>, Option<&str>) {
        match self {
            Self::Slot { slot } => (Some(*slot), None),
            Self::Name { name } => (None, Some(name)),
        }
    }

    pub(super) fn transfer(&self, quantity: u32) -> Asset<'_> {
        let (slot, name) = self.parts();
        Asset::Item {
            slot,
            name,
            quantity,
        }
    }

    pub(super) fn quantity(&self, inventory: &[InventoryItem]) -> Option<u64> {
        match self {
            Self::Slot { slot } => Some(
                inventory
                    .iter()
                    .find(|item| item.slot == *slot)
                    .map_or(0, |item| u64::from(item.quantity)),
            ),
            Self::Name { name } => {
                // An unnamed stack could be a match. Don't report a false exact total.
                let mut total = 0;
                for item in inventory {
                    if item.name.as_deref()?.eq_ignore_ascii_case(name) {
                        total += u64::from(item.quantity);
                    }
                }
                Some(total)
            }
        }
    }
}

const fn one() -> u32 {
    1
}

#[derive(Deserialize, schemars::JsonSchema)]
#[schemars(extend("unevaluatedProperties" = false))]
pub(super) struct DropItem {
    pub(super) client: String,
    #[serde(flatten)]
    pub(super) item: ItemSelector,
    /// Quantity from one stack. Use a slot for duplicate names.
    #[serde(default = "one")]
    #[schemars(range(min = 1))]
    pub(super) quantity: u32,
    #[schemars(range(min = 0))]
    pub(super) x: i32,
    #[schemars(range(min = 0))]
    pub(super) y: i32,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[schemars(extend("unevaluatedProperties" = false))]
pub(super) struct GiveItem {
    pub(super) client: String,
    #[serde(flatten)]
    pub(super) item: ItemSelector,
    /// Quantity from one stack. Player offers are limited to 255.
    #[serde(default = "one")]
    #[schemars(range(min = 1))]
    pub(super) quantity: u32,
    /// Visible player, monster or NPC by object ID or unique name.
    pub(super) target: ObjectTarget,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct DropGold {
    pub(super) client: String,
    #[schemars(range(min = 1))]
    pub(super) amount: u32,
    #[schemars(range(min = 0))]
    pub(super) x: i32,
    #[schemars(range(min = 0))]
    pub(super) y: i32,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct GiveGold {
    pub(super) client: String,
    #[schemars(range(min = 1))]
    pub(super) amount: u32,
    /// Visible player, monster or NPC by object ID or unique name.
    pub(super) target: ObjectTarget,
}

pub(super) fn changed_slot(
    before: &[EquipmentItem],
    after: &[EquipmentItem],
    filter: Option<EquipmentSlot>,
) -> Option<crate::state::EquipmentSlot> {
    // Most observations only change other parts of the character.
    if before == after {
        return None;
    }
    fn worn(items: &[EquipmentItem], slot: EquipmentSlot) -> Option<(u16, u8, Option<&str>)> {
        let item = items.iter().find(|item| item.slot == slot)?;
        Some((item.sprite, item.dye_color, item.name.as_deref()))
    }

    before
        .iter()
        .chain(after)
        .map(|item| item.slot)
        .filter(|&slot| filter.is_none_or(|requested| requested == slot))
        .find(|&slot| worn(before, slot) != worn(after, slot))
        .map(Into::into)
}
