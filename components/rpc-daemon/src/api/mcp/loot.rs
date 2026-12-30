//! Ground item observations and carried capacity.
use super::{ApiError, ApiState, Destination, movement, snapshot, travel::Position};
use crate::{api::invalid_object_query, state::ObservationMetadata};
use darpc_model::{CharacterSnapshot, ClientSnapshot, WorldObject};
use darpc_protocol::MAX_ITEM_SLOT;
use rmcp::schemars;
use serde::{Deserialize, Serialize};
use std::num::NonZeroU32;

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(inline, extend("dependentRequired" = {"x":["y"],"y":["x"]}))]
pub(super) struct Filter {
    /// Optional zero-based tile. Supply x and y together.
    #[schemars(range(min = 0))]
    pub(super) x: Option<i32>,
    #[schemars(range(min = 0))]
    pub(super) y: Option<i32>,
    /// Ground item ID from get_nearby_objects, distinct from inventory slot.
    pub(super) object_id: Option<NonZeroU32>,
    /// Match the ground sprite, which need not be unique.
    sprite: Option<u16>,
    dye_color: Option<u8>,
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
    pub(super) fn select(&self, object: &WorldObject) -> Option<Item> {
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
}

#[derive(Deserialize, schemars::JsonSchema)]
#[schemars(extend("unevaluatedProperties"=false,"dependentRequired"={"x":["y"],"y":["x"]}))]
pub(super) struct Find {
    client: String,
    #[serde(flatten)]
    filter: Filter,
    /// Inclusive cardinal distance from the character.
    max_distance: Option<u32>,
    #[schemars(range(min = 1, max = 100))]
    limit: Option<u8>,
}

#[derive(Serialize)]
struct DropInfo {
    #[serde(flatten)]
    item: Item,
    distance: u32,
    items_on_tile: usize,
}

#[derive(Serialize)]
pub(super) struct Found {
    observation: ObservationMetadata,
    items: Vec<DropInfo>,
}

fn objects(game: &ClientSnapshot) -> Result<&[WorldObject], ApiError> {
    game.objects
        .as_deref()
        .ok_or_else(|| invalid_object_query("Ground objects are unavailable"))
}

pub(super) fn on_tile(game: &ClientSnapshot, tile: (i32, i32)) -> usize {
    game.objects
        .iter()
        .flatten()
        .filter(|o| matches!(o, WorldObject::Item { .. }) && o.position() == tile)
        .count()
}

pub(super) fn ground(game: &ClientSnapshot, id: u32) -> Option<&WorldObject> {
    game.objects
        .as_ref()?
        .iter()
        .find(|o| matches!(o, WorldObject::Item { id: actual, .. } if *actual == id))
}

pub(super) fn find(state: &ApiState, q: Find) -> Result<Found, ApiError> {
    let (id, s) = snapshot::resolve(state, &q.client)?;
    let here = Position::read(&s)
        .ok_or_else(|| invalid_object_query("A current map position is required"))?;
    let limit = q.limit.unwrap_or(20);
    if !(1..=100).contains(&limit) {
        return Err(invalid_object_query("limit must be 1 to 100"));
    }
    match (q.filter.x, q.filter.y) {
        (Some(x), Some(y)) => movement::validate_destination(id.pid, &s, Destination { x, y })?,
        (None, None) => {}
        _ => return Err(invalid_object_query("Supply x and y together")),
    }
    let mut items: Vec<_> = objects(&s)?
        .iter()
        .filter_map(|o| {
            let item = q.filter.select(o)?;
            let distance = movement::tile_distance(here.x, here.y, item.x, item.y);
            if q.max_distance.is_some_and(|max| distance > max) {
                return None;
            }
            Some((distance, item))
        })
        .collect();
    items.sort_unstable_by_key(|(d, item)| (*d, item.object_id));
    let items = items
        .into_iter()
        .take(limit.into())
        .map(|(distance, item)| DropInfo {
            items_on_tile: on_tile(&s, (item.x, item.y)),
            item,
            distance,
        })
        .collect();
    Ok(Found {
        observation: ObservationMetadata::from_model(id.pid, &s),
        items,
    })
}

pub(super) fn available(c: &CharacterSnapshot) -> Option<u8> {
    let mut free = [true; MAX_ITEM_SLOT as usize];
    for item in c.inventory.as_ref()? {
        if (1..=MAX_ITEM_SLOT).contains(&item.slot) {
            free[usize::from(item.slot - 1)] = false;
        }
    }
    Some(free.iter().fold(0u8, |n, v| n + u8::from(*v)))
}

#[derive(Serialize)]
pub(super) struct Capacity {
    observation: ObservationMetadata,
    total_slots: u8,
    available_slots: Option<u8>,
    used_slots: Option<u8>,
    slot_usage_percent: Option<f64>,
    weight: u32,
    max_weight: u32,
    remaining_weight: u32,
    weight_usage_percent: Option<f64>,
}

fn measure(pid: u32, s: &ClientSnapshot) -> Result<Capacity, ApiError> {
    let c = s
        .character
        .as_ref()
        .ok_or_else(|| invalid_object_query("Character unavailable"))?;
    let available_slots = available(c);
    let used_slots = available_slots.map(|free| MAX_ITEM_SLOT - free);
    Ok(Capacity {
        observation: ObservationMetadata::from_model(pid, s),
        total_slots: MAX_ITEM_SLOT,
        available_slots,
        used_slots,
        slot_usage_percent: used_slots.map(|n| 100.0 * f64::from(n) / f64::from(MAX_ITEM_SLOT)),
        weight: c.weight,
        max_weight: c.max_weight,
        remaining_weight: c.max_weight.saturating_sub(c.weight),
        weight_usage_percent: (c.max_weight > 0)
            .then(|| 100.0 * f64::from(c.weight) / f64::from(c.max_weight)),
    })
}

pub(super) fn capacity(state: &ApiState, client: &str) -> Result<Capacity, ApiError> {
    let (id, s) = snapshot::resolve(state, client)?;
    measure(id.pid, &s)
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Check {
    client: String,
    object_id: NonZeroU32,
}

#[derive(Serialize)]
pub(super) struct Assessment {
    #[serde(flatten)]
    capacity: Capacity,
    object_id: u32,
    visible: bool,
    distance: Option<u32>,
    in_range: Option<bool>,
    items_on_tile: Option<usize>,
    ready: bool,
}

pub(super) fn check(state: &ApiState, q: Check) -> Result<Assessment, ApiError> {
    let (identity, s) = snapshot::resolve(state, &q.client)?;
    objects(&s)?;
    let capacity = measure(identity.pid, &s)?;
    let object_id = q.object_id.get();
    let item = ground(&s, object_id);
    let distance = item.and_then(|_| super::navigation::object_distance(&s, object_id));
    let in_range = distance.map(|d| d <= 1);
    let items_on_tile = item.map(|o| on_tile(&s, o.position()));
    let ready = in_range == Some(true)
        && items_on_tile == Some(1)
        && capacity.available_slots.is_some_and(|n| n > 0);
    Ok(Assessment {
        capacity,
        object_id,
        visible: item.is_some(),
        distance,
        in_range,
        items_on_tile,
        ready,
    })
}
