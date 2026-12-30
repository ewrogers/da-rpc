//! The object list describes dynamic occupants. Terrain checks belong to the client walker.

use super::{
    ApiError, ClientSnapshot, Destination, Gateway, Position, Server, conflict, current, movement,
    position, snapshot,
};
use crate::{
    api::mcp::{Detail, TileTarget, nearby::NearbyObject},
    state::ObservationMetadata,
};
use darpc_model::WorldObject;
use serde::Serialize;

#[derive(Serialize)]
pub(in crate::api::mcp) struct TileInfo {
    observation: ObservationMetadata,
    #[serde(flatten)]
    position: Position,
    distance: u32,
    occupied: Option<bool>,
    objects: Option<Vec<NearbyObject>>,
    waypoints: Vec<String>,
    gateways: Vec<TileGateway>,
}

#[derive(Serialize)]
struct TileGateway {
    role: Role,
    gateway: Gateway,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Role {
    Approach,
    Exit,
    Arrival,
}

impl TileGateway {
    fn at(gateway: Gateway, tile: Position) -> Option<Self> {
        let role = if gateway.approach == tile {
            Role::Approach
        } else if gateway.exit == tile {
            Role::Exit
        } else if gateway.arrival == tile {
            Role::Arrival
        } else {
            return None;
        };
        Some(Self { role, gateway })
    }
}

fn other_objects(
    snapshot: &ClientSnapshot,
    tile: Destination,
) -> Option<impl Iterator<Item = &WorldObject>> {
    let own = snapshot.character.as_ref()?.id;
    Some(snapshot.objects.as_deref()?.iter().filter(move |object| {
        object.position() == (tile.x, tile.y)
            && !matches!(object, WorldObject::Player { id, .. } if Some(*id) == own)
    }))
}

// There is no per-tile visibility mask. Limit negative observations to the
// character's tile, a single cardinal step, or a tile with a tracked object.
pub(in crate::api::mcp) fn occupied(snapshot: &ClientSnapshot, tile: Destination) -> Option<bool> {
    let here = Position::read(snapshot)?;
    let distance = movement::tile_distance(here.x, here.y, tile.x, tile.y);
    let mut observed = distance <= 1;
    let mut ambiguous_self = false;
    for object in other_objects(snapshot, tile)? {
        observed = true;
        if distance == 0
            && matches!(object, WorldObject::Player { .. })
            && snapshot.character.as_ref()?.id.is_none()
        {
            ambiguous_self = true;
        } else if object.is_solid() {
            return Some(true);
        }
    }
    (observed && !ambiguous_self).then_some(false)
}

pub(in crate::api::mcp) async fn read(
    server: &Server,
    args: TileTarget,
) -> Result<TileInfo, ApiError> {
    let (identity, initial) = snapshot::resolve(&server.state, &args.client)?;
    let pid = identity.pid;
    let tile = Destination {
        x: args.x,
        y: args.y,
    };
    let start = position(pid, &initial)?;
    movement::validate_destination(pid, &initial, tile)?;
    let (graph, saved) = tokio::try_join!(
        server.travel.store.read(pid),
        server.travel.waypoints.read(pid)
    )?;
    let latest = current(&server.state, identity)?;
    let here = position(pid, &latest)?;
    if here.map_id != start.map_id || initial.world_generation != latest.world_generation {
        return Err(conflict(
            pid,
            "map_changed",
            "The client left the requested map",
        ));
    }
    movement::validate_destination(pid, &latest, tile)?;
    let position = Position {
        map_id: here.map_id,
        x: tile.x,
        y: tile.y,
    };
    let occupied = occupied(&latest, tile);
    let objects = other_objects(&latest, tile)
        .map(|objects| {
            objects
                .map(|obj| NearbyObject::project(obj, Detail::Compact))
                .collect::<Vec<_>>()
        })
        .filter(|rows| occupied.is_some() || !rows.is_empty());
    Ok(TileInfo {
        observation: ObservationMetadata::from_model(pid, &latest),
        position,
        distance: movement::tile_distance(here.x, here.y, tile.x, tile.y),
        occupied,
        objects,
        waypoints: saved
            .waypoints
            .into_iter()
            .filter(|w| w.position == position)
            .map(|w| w.name)
            .collect(),
        gateways: graph
            .exits
            .into_iter()
            .filter_map(|gate| TileGateway::at(gate, position))
            .collect(),
    })
}
