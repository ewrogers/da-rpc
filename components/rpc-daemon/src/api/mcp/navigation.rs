//! Resolve the character and a visible object from one observation, then send at most one action.

use super::{
    ActionDirection, ApiError, ApiState, CommandStatus, Destination, ToolResult,
    WalkDestinationOptions, WalkOptions, command, commands, movement, output,
};
use crate::stream::EventObservation;
use axum::http::StatusCode;
use darpc_model::{ClientSnapshot, MapLocation, WorldObject};
use rmcp::schemars;
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, num::NonZeroU32};

pub(super) const fn adjacent() -> u8 {
    1
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct WalkToObject {
    /// PID as a string or character name.
    client: String,
    /// Visible ID from get_nearby_objects.
    object_id: NonZeroU32,
    /// Maximum distance in cardinal steps. Zero requests the object's own tile.
    #[serde(default = "adjacent")]
    #[schemars(range(min = 0, max = u8::MAX))]
    distance: u8,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct FaceObject {
    /// PID as a string or character name.
    client: String,
    /// Visible ID from get_nearby_objects.
    object_id: NonZeroU32,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct SelectFieldMap {
    /// PID as a string or character name.
    pub(super) client: String,
    /// Current field_map.revision, distinct from observation.revision.
    pub(super) revision: NonZeroU32,
    /// Zero-based index from field_map.destinations.
    #[schemars(range(min = 0, max = u8::MAX))]
    pub(super) destination_index: u8,
}

struct Positions<'a> {
    map: &'a MapLocation,
    objects: &'a [WorldObject],
    origin: (i32, i32),
    target: (i32, i32),
}

fn conflict(pid: u32, code: &'static str, message: &'static str) -> ApiError {
    ApiError::new(StatusCode::CONFLICT, code, message, Some(pid))
}

impl<'a> Positions<'a> {
    fn read(snapshot: &'a ClientSnapshot, id: u32) -> Option<Self> {
        let map = snapshot.character.as_ref()?.location.as_ref()?;
        let objects = snapshot.objects.as_deref()?;
        let origin = (map.x?, map.y?);
        let target = objects.iter().find(|o| o.id() == id)?.position();
        let valid = |(x, y)| (0..map.width).contains(&x) && (0..map.height).contains(&y);
        (valid(origin) && valid(target)).then_some(Self {
            map,
            objects,
            origin,
            target,
        })
    }

    fn require(pid: u32, snapshot: &'a ClientSnapshot, id: NonZeroU32) -> Result<Self, ApiError> {
        Self::read(snapshot, id.get()).ok_or_else(|| {
            conflict(
                pid,
                "object_position_unavailable",
                "Both positions must be known on the current map. Check get_nearby_objects",
            )
        })
    }

    fn distance(&self) -> u32 {
        let (x, y) = self.origin;
        movement::tile_distance(x, y, self.target.0, self.target.1)
    }

    fn direction(&self) -> Option<ActionDirection> {
        let (x, y) = self.origin;
        let (tx, ty) = self.target;
        bearing((x, y), (tx, ty))
    }

    // Only the client can check terrain. Row-major order breaks equal-distance ties.
    fn destination(&self, distance: u8) -> Option<Destination> {
        let blocked: HashSet<_> = self
            .objects
            .iter()
            .filter(|o| o.is_solid())
            .map(WorldObject::position)
            .collect();
        let (tx, ty) = self.target;
        let (x, y) = self.origin;
        let radius = i32::from(distance);
        let rows = (ty - radius).max(0)..=ty.saturating_add(radius).min(self.map.height - 1);
        rows.flat_map(|row| {
            let span = radius - (ty - row).abs();
            let columns = (tx - span).max(0)..=tx.saturating_add(span).min(self.map.width - 1);
            columns.map(move |col| (col, row))
        })
        .filter(|pos| !blocked.contains(pos))
        .min_by_key(|&(col, row)| movement::tile_distance(x, y, col, row))
        .map(|(x, y)| Destination { x, y })
    }
}

pub(super) fn object_distance(snapshot: &ClientSnapshot, id: u32) -> Option<u32> {
    Some(Positions::read(snapshot, id)?.distance())
}

pub(super) async fn face(state: &ApiState, args: FaceObject) -> Result<CommandStatus, ApiError> {
    let (pid, identity, snapshot) = commands::action_client(state, &args.client)?;
    let positions = Positions::require(pid, &snapshot, args.object_id)?;
    let direction = positions.direction().ok_or_else(|| {
        conflict(
            pid,
            "same_tile",
            "An object on your own tile has no facing direction",
        )
    })?;
    movement::face_for(state, identity, direction).await
}

#[derive(Serialize)]
struct ObjectWalk {
    object_id: NonZeroU32,
    map_id: u32,
    destination: Destination,
    #[serde(flatten)]
    status: CommandStatus,
}

pub(super) async fn walk(state: &ApiState, args: WalkToObject) -> ToolResult {
    let (pid, identity, snapshot) = match commands::action_client(state, &args.client) {
        Ok(client) => client,
        Err(error) => return command(Err(error)),
    };
    let positions = match Positions::require(pid, &snapshot, args.object_id) {
        Ok(positions) => positions,
        Err(error) => return command(Err(error)),
    };
    let distance = positions.distance();
    if distance <= u32::from(args.distance) {
        return output(
            serde_json::json!({
                "state": "already_in_range",
                "observation": EventObservation::from_snapshot(pid, identity, &snapshot),
                "map_id": positions.map.id,
                "object_id": args.object_id,
                "distance": distance,
            }),
            false,
        );
    }
    let Some(destination) = positions.destination(args.distance) else {
        return command(Err(conflict(
            pid,
            "no_approach_tile",
            "All tiles in the requested range contain visible solid objects",
        )));
    };
    let walk = WalkOptions::Destination(WalkDestinationOptions { destination });
    match movement::start_walk_for(state, identity, &snapshot, walk).await {
        Ok(status) => {
            let failed = status.is_error();
            output(
                ObjectWalk {
                    object_id: args.object_id,
                    map_id: positions.map.id,
                    destination,
                    status,
                },
                failed,
            )
        }
        Err(error) => command(Err(error)),
    }
}

pub(super) fn bearing((x, y): (i32, i32), (tx, ty): (i32, i32)) -> Option<ActionDirection> {
    if (x, y) == (tx, ty) {
        None
    } else if x.abs_diff(tx) >= y.abs_diff(ty) {
        Some(if x < tx {
            ActionDirection::East
        } else {
            ActionDirection::West
        })
    } else {
        Some(if y < ty {
            ActionDirection::South
        } else {
            ActionDirection::North
        })
    }
}
