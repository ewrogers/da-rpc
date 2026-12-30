//! Ground objects have stable IDs and visual fields. Only correlated pickup feedback has a name.

use super::{ApiError, ClientSnapshot, Condition, Destination, Outcome, WorldObject, movement};
use crate::stream::PickupFeedback;
use axum::http::StatusCode;
use darpc_model::ObjectUpdate;
use rmcp::schemars;
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, num::NonZeroU32};

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(inline, extend("dependentRequired" = {"x":["y"],"y":["x"]}))]
pub(super) struct Filter {
    /// Optional zero-based tile. Supply x and y together.
    #[schemars(range(min = 0))]
    x: Option<i32>,
    #[schemars(range(min = 0))]
    y: Option<i32>,
    /// Ground item ID from get_nearby_objects, distinct from inventory slot.
    object_id: Option<NonZeroU32>,
    /// Match the ground sprite, which need not be unique.
    sprite: Option<u16>,
    dye_color: Option<u8>,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(inline, extend("dependentRequired" = {"x":["y"],"y":["x"]}))]
pub(super) struct PickupFilter {
    /// Optional attempted pickup tile. Supply x and y together.
    #[schemars(range(min = 0))]
    x: Option<i32>,
    #[schemars(range(min = 0))]
    y: Option<i32>,
    /// Exact item name from the failure message, ignoring ASCII case.
    #[schemars(length(min = 1))]
    name: Option<String>,
}

pub(super) fn validate(
    pid: u32,
    initial: &ClientSnapshot,
    condition: &Condition,
) -> Result<(), ApiError> {
    let invalid =
        |message| ApiError::new(StatusCode::BAD_REQUEST, "invalid_wait", message, Some(pid));
    let (x, y) = match condition {
        Condition::GroundItemAppeared(f) | Condition::GroundItemDisappeared(f) => (f.x, f.y),
        Condition::PickupCarryLimitReached(f) => {
            if f.name.as_ref().is_some_and(|s| s.trim().is_empty()) {
                return Err(invalid("Invalid pickup item name"));
            }
            (f.x, f.y)
        }
        _ => return Ok(()),
    };
    match (x, y) {
        (Some(x), Some(y)) => movement::validate_destination(pid, initial, Destination { x, y }),
        (None, None) if super::map_id(initial).is_some() => Ok(()),
        (None, None) => Err(invalid("A starting map is required")),
        _ => Err(invalid("Supply both x and y or neither")),
    }
}

impl PickupFilter {
    pub(super) fn check(&self, feedback: PickupFeedback) -> Option<Outcome> {
        let (position, destination_slot) = feedback.target();
        if self.x.is_some_and(|x| x != position.x)
            || self.y.is_some_and(|y| y != position.y)
            || self
                .name
                .as_ref()
                .is_some_and(|name| !name.eq_ignore_ascii_case(&feedback.item_name))
        {
            return None;
        }
        Some(Outcome::PickupCarryLimitReached {
            x: position.x,
            y: position.y,
            destination_slot,
            item_name: feedback.item_name,
            limit: feedback.limit,
            reason: feedback.reason,
        })
    }
}

#[derive(Serialize)]
pub(super) struct Item {
    object_id: u32,
    sprite: u16,
    dye_color: u8,
    x: i32,
    y: i32,
    z_index: u16,
}

impl Filter {
    fn select(&self, object: &WorldObject) -> Option<Item> {
        let WorldObject::Item {
            id,
            sprite,
            dye_color,
            x,
            y,
            z_index,
        } = *object
        else {
            return None;
        };
        if self.object_id.is_some_and(|wanted| wanted.get() != id)
            || self.sprite.is_some_and(|wanted| wanted != sprite)
            || self.dye_color.is_some_and(|wanted| wanted != dye_color)
            || self.x.is_some_and(|wanted| wanted != x)
            || self.y.is_some_and(|wanted| wanted != y)
        {
            return None;
        }
        Some(Item {
            object_id: id,
            sprite,
            dye_color,
            x,
            y,
            z_index,
        })
    }

    pub(super) fn initial(&self, current: &ClientSnapshot) -> Option<Outcome> {
        self.object_id?;
        let item = current
            .objects
            .as_ref()?
            .iter()
            .find_map(|object| self.select(object))?;
        Some(Outcome::GroundItemAppeared(item))
    }
}

// An appeared event can redraw an existing ID. Track membership across individual
// updates so a quick drop and pickup in the same batch can both be observed.
pub(super) struct Watch<'a> {
    filter: &'a Filter,
    appearing: bool,
    known: Option<HashSet<u32>>,
}

fn item_ids(objects: &[WorldObject]) -> HashSet<u32> {
    objects
        .iter()
        .filter(|o| matches!(o, WorldObject::Item { .. }))
        .map(WorldObject::id)
        .collect()
}

impl<'a> Watch<'a> {
    pub(super) fn new(condition: &'a Condition, initial: &ClientSnapshot) -> Option<Self> {
        let (filter, appearing) = match condition {
            Condition::GroundItemAppeared(filter) => (filter, true),
            Condition::GroundItemDisappeared(filter) => (filter, false),
            _ => return None,
        };
        Some(Self {
            filter,
            appearing,
            known: initial.objects.as_deref().map(item_ids),
        })
    }

    pub(super) fn event(&mut self, update: &ObjectUpdate) -> Option<Outcome> {
        let known = self.known.as_mut()?;
        match update {
            ObjectUpdate::Appeared(object @ WorldObject::Item { id, .. }) => {
                if !known.insert(*id) || !self.appearing {
                    return None;
                }
                self.filter.select(object).map(Outcome::GroundItemAppeared)
            }
            ObjectUpdate::Disappeared(object @ WorldObject::Item { id, .. }) => {
                if !known.remove(id) || self.appearing {
                    return None;
                }
                self.filter
                    .select(object)
                    .map(Outcome::GroundItemDisappeared)
            }
            ObjectUpdate::Appeared(object) => {
                known.remove(&object.id());
                None
            }
            _ => None,
        }
    }

    pub(super) fn snapshot(
        &mut self,
        previous: &ClientSnapshot,
        current: &ClientSnapshot,
    ) -> Option<Outcome> {
        let Some(before) =
            std::mem::replace(&mut self.known, current.objects.as_deref().map(item_ids))
        else {
            // The first known view can establish presence by ID, but cannot prove a change.
            return if self.appearing {
                self.filter.initial(current)
            } else {
                None
            };
        };
        let after = self.known.as_ref()?;
        if self.appearing {
            current
                .objects
                .as_ref()?
                .iter()
                .filter(|o| !before.contains(&o.id()))
                .find_map(|o| self.filter.select(o))
                .map(Outcome::GroundItemAppeared)
        } else {
            previous
                .objects
                .as_ref()?
                .iter()
                .filter(|o| before.contains(&o.id()) && !after.contains(&o.id()))
                .find_map(|o| self.filter.select(o))
                .map(Outcome::GroundItemDisappeared)
        }
    }
}
