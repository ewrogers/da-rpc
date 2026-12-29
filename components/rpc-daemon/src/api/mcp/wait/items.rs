//! Inventory totals and durability observations for one character.

use super::{ApiError, EquipmentSlot, EquipmentSlotName, ItemSelector, Outcome};
use axum::http::StatusCode;
use darpc_model::{CharacterSnapshot, EquipmentItem, InventoryItem};
use darpc_protocol::{ItemSlot, MAX_ITEM_SLOT};
use rmcp::schemars;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, schemars::JsonSchema)]
#[schemars(extend("unevaluatedProperties" = false))]
pub(super) struct QuantityChange {
    /// Pre-action quantity. Omit to compare successive inventory observations.
    pub(super) from: Option<u64>,
    #[serde(flatten)]
    pub(super) item: ItemSelector,
}

#[derive(Serialize)]
pub(super) struct Change {
    previous_quantity: u64,
    quantity: u64,
    pub(super) delta: i64,
}

impl QuantityChange {
    pub(super) fn changed(
        &self,
        prior: Option<&CharacterSnapshot>,
        current: &CharacterSnapshot,
    ) -> Option<Change> {
        let previous_quantity = self
            .from
            .or_else(|| self.item.quantity(prior?.inventory.as_deref()?))?;
        let quantity = self.item.quantity(current.inventory.as_deref()?)?;
        Some(Change {
            previous_quantity,
            quantity,
            delta: i64::try_from(quantity).ok()? - i64::try_from(previous_quantity).ok()?,
        })
    }
}

pub(super) fn validate_quantity(
    item: &ItemSelector,
    from: Option<u64>,
) -> Result<(), &'static str> {
    let slots = match item {
        ItemSelector::Slot { slot } if ItemSlot::new(*slot).is_none() => {
            return Err("Invalid inventory slot");
        }
        ItemSelector::Name { name } if name.trim().is_empty() => {
            return Err("Item name must not be blank");
        }
        ItemSelector::Slot { .. } => 1,
        ItemSelector::Name { .. } => u64::from(MAX_ITEM_SLOT),
    };
    if from.is_some_and(|n| n > slots * u64::from(u32::MAX)) {
        return Err("from exceeds the maximum inventory quantity for this selector");
    }
    Ok(())
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
#[schemars(inline, extend("oneOf" = [
    {"required":["slot"]}, {"required":["equipment_slot"]}, {"required":["name"]}
]))]
pub(super) enum DurabilityTarget {
    Slot {
        /// One-based inventory slot.
        #[schemars(range(min = 1, max = MAX_ITEM_SLOT))]
        slot: u8,
    },
    Equipment {
        /// Worn slot from get_equipment.
        equipment_slot: EquipmentSlotName,
    },
    Name {
        /// Unique item name across inventory and equipment, ignoring ASCII case.
        #[schemars(length(min = 1))]
        name: String,
    },
}

#[derive(PartialEq, Serialize)]
#[serde(untagged)]
enum Place {
    Inventory { slot: u8 },
    Equipment { equipment_slot: EquipmentSlot },
}

#[derive(Serialize)]
pub(super) struct Durability {
    #[serde(flatten)]
    place: Place,
    name: Option<String>,
    durability: u32,
    max_durability: u32,
}

struct Reading<'a> {
    place: Place,
    name: Option<&'a str>,
    sprite: u16,
    dye_color: u8,
    durability: u32,
    max_durability: u32,
}

impl<'a> Reading<'a> {
    fn carried(item: &'a InventoryItem) -> Self {
        Self {
            place: Place::Inventory { slot: item.slot },
            name: item.name.as_deref(),
            sprite: item.sprite,
            dye_color: item.dye_color,
            durability: item.durability,
            max_durability: item.max_durability,
        }
    }

    fn worn(item: &'a EquipmentItem) -> Self {
        Self {
            place: Place::Equipment {
                equipment_slot: item.slot.into(),
            },
            name: item.name.as_deref(),
            sprite: item.sprite,
            dye_color: item.dye_color,
            durability: item.durability,
            max_durability: item.max_durability,
        }
    }

    fn same_item(&self, other: &Self) -> bool {
        self.place == other.place
            && self.name == other.name
            && self.sprite == other.sprite
            && self.dye_color == other.dye_color
            && self.max_durability == other.max_durability
    }

    fn result(self) -> Durability {
        Durability {
            place: self.place,
            name: self.name.map(str::to_owned),
            durability: self.durability,
            max_durability: self.max_durability,
        }
    }
}

impl DurabilityTarget {
    pub(super) fn validate(&self) -> Result<(), &'static str> {
        match self {
            Self::Slot { slot } if ItemSlot::new(*slot).is_none() => Err("Invalid inventory slot"),
            Self::Name { name } if name.trim().is_empty() => Err("Item name must not be blank"),
            _ => Ok(()),
        }
    }

    fn read<'a>(
        &self,
        pid: u32,
        character: &'a CharacterSnapshot,
    ) -> Result<Option<Reading<'a>>, ApiError> {
        let inventory = character.inventory.as_deref();
        let equipment = character.equipment.as_deref();
        let item = match self {
            Self::Slot { slot } => inventory
                .and_then(|items| items.iter().find(|item| item.slot == *slot))
                .map(Reading::carried),
            Self::Equipment { equipment_slot } => equipment
                .and_then(|items| {
                    items
                        .iter()
                        .find(|item| item.slot == (*equipment_slot).into())
                })
                .map(Reading::worn),
            Self::Name { name } => {
                let (Some(inventory), Some(equipment)) = (inventory, equipment) else {
                    return Ok(None);
                };
                let mut found = None;
                for entry in inventory
                    .iter()
                    .map(Reading::carried)
                    .chain(equipment.iter().map(Reading::worn))
                {
                    let Some(label) = entry.name else {
                        return Ok(None);
                    };
                    if label.eq_ignore_ascii_case(name) && found.replace(entry).is_some() {
                        return Err(ApiError::new(
                            StatusCode::CONFLICT,
                            "ambiguous_item_name",
                            "More than one item has this name. Supply slot or equipment_slot",
                            Some(pid),
                        ));
                    }
                }
                found
            }
        };
        Ok(item.filter(|r| r.max_durability > 0 && r.durability <= r.max_durability))
    }

    pub(super) fn full(
        &self,
        pid: u32,
        character: &CharacterSnapshot,
    ) -> Result<Option<Outcome>, ApiError> {
        Ok(self
            .read(pid, character)?
            .filter(|r| r.durability == r.max_durability)
            .map(|r| Outcome::DurabilityFull(r.result())))
    }

    pub(super) fn increased(
        &self,
        pid: u32,
        prior: Option<&CharacterSnapshot>,
        character: &CharacterSnapshot,
    ) -> Result<Option<Outcome>, ApiError> {
        let Some(current) = self.read(pid, character)? else {
            return Ok(None);
        };
        let Some(prior) = prior else { return Ok(None) };
        let Some(previous) = self.read(pid, prior)? else {
            return Ok(None);
        };
        Ok(
            (previous.same_item(&current) && current.durability > previous.durability).then(|| {
                Outcome::DurabilityIncreased {
                    previous_durability: previous.durability,
                    delta: current.durability - previous.durability,
                    item: current.result(),
                }
            }),
        )
    }
}
