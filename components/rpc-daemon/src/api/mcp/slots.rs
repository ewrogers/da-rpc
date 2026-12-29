//! Compact slot projections and selectors for inventory, skills and spells.

use super::{ApiError, ApiState, ItemSelector, snapshot};
use crate::{
    commands::{
        CommandStatus, SlotSelector, SwapSlotsOptions,
        ability::AbilitySelector,
        slots::{self, Contents, Details, Panel},
    },
    state::ObservationMetadata,
};
use rmcp::schemars;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct GetSlotLayout {
    /// PID as a string or character name.
    client: String,
    /// One panel per request. Defaults to inventory.
    #[serde(default)]
    panel: Panel,
}

#[derive(Serialize)]
pub(super) struct Layout {
    observation: ObservationMetadata,
    panel: Panel,
    capacity: u8,
    occupied: Vec<Occupied>,
    empty: Vec<u8>,
}

#[derive(Serialize)]
struct Occupied {
    slot: u8,
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    quantity: Option<u32>,
}

pub(super) fn read(state: &ApiState, query: GetSlotLayout) -> Result<Layout, ApiError> {
    let (identity, current) = snapshot::resolve(state, &query.client)?;
    let panel = query.panel;
    let view = panel.require(identity.pid, &current)?;
    let capacity = panel.capacity();
    let mut occupied = Vec::new();
    let mut free = vec![true; usize::from(capacity) + 1];
    for (slot, entry) in view.entries() {
        // The special gold slot is outside the usable inventory range.
        if !(1..=capacity).contains(&slot) {
            continue;
        }
        free[usize::from(slot)] = false;
        occupied.push(Occupied {
            slot,
            name: entry.name.map(str::to_owned),
            quantity: match entry.details {
                Details::Item { quantity, .. } => Some(quantity),
                Details::Ability { .. } => None,
            },
        });
    }
    occupied.sort_unstable_by_key(|entry| entry.slot);
    let empty = (1..=capacity)
        .filter(|slot| free[usize::from(*slot)])
        .collect();
    Ok(Layout {
        observation: ObservationMetadata::from_model(identity.pid, &current),
        panel,
        capacity,
        occupied,
        empty,
    })
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Swap<T> {
    /// PID as a string or character name.
    client: String,
    /// Occupied slot or unique name.
    source: T,
    /// A slot (which may be empty) or a unique name.
    destination: T,
}

impl From<ItemSelector> for SlotSelector {
    fn from(selector: ItemSelector) -> Self {
        match selector {
            ItemSelector::Slot { slot } => Self {
                slot: Some(slot),
                name: None,
            },
            ItemSelector::Name { name } => Self {
                slot: None,
                name: Some(name),
            },
        }
    }
}

impl From<AbilitySelector> for SlotSelector {
    fn from(selector: AbilitySelector) -> Self {
        match selector {
            AbilitySelector::Slot { slot } => Self {
                slot: Some(slot),
                name: None,
            },
            AbilitySelector::Name { name } => Self {
                slot: None,
                name: Some(name),
            },
        }
    }
}

impl<T: Into<SlotSelector>> Swap<T> {
    pub(super) async fn submit(
        self,
        state: &ApiState,
        panel: Panel,
    ) -> Result<CommandStatus, ApiError> {
        let request = SwapSlotsOptions {
            source: self.source.into(),
            destination: self.destination.into(),
        };
        slots::checked_swap(state, &self.client, panel, &request).await
    }
}

#[derive(Serialize)]
pub(super) struct Entry {
    name: Option<String>,
    #[serde(flatten)]
    details: Details,
}

impl From<Contents<'_>> for Entry {
    fn from(entry: Contents<'_>) -> Self {
        Self {
            name: entry.name.map(str::to_owned),
            details: entry.details,
        }
    }
}
