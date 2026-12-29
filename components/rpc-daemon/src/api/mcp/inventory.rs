//! Inventory selection and observed changes to worn equipment.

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
