//! Facing is observed on the local player object, independently of the map location.
use super::{
    ActionDirection, ApiError, ApiState, CommandStatus, Detail, combat, commands, navigation,
    nearby::NearbyObject, snapshot, travel::Position,
};
use crate::{registry::combat::same_actor, state::ObservationMetadata};
use axum::http::StatusCode;
use darpc_model::{ClientSnapshot, Direction, WorldObject};
use rmcp::schemars;
use serde::{Deserialize, Serialize};
use std::num::NonZeroU32;

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Target {
    pub(super) client: String,
    pub(super) object_id: NonZeroU32,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Attack {
    client: String,
    /// Require this visible actor alone on the tile directly ahead.
    object_id: Option<NonZeroU32>,
}

fn unavailable(pid: u32) -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "facing_unavailable",
        "A current position and matching local player object are required",
        Some(pid),
    )
}

pub(super) fn facing(s: &ClientSnapshot) -> Option<(ActionDirection, Position)> {
    let mut tile = Position::read(s)?;
    let own = s.character.as_ref()?.id?;
    let WorldObject::Player {
        x, y, direction, ..
    } = s.objects.as_ref()?.iter().find(|o| o.id() == own)?
    else {
        return None;
    };
    if (*x, *y) != (tile.x, tile.y) {
        return None;
    }
    let dir = match direction {
        Direction::North => {
            tile.y -= 1;
            ActionDirection::North
        }
        Direction::South => {
            tile.y += 1;
            ActionDirection::South
        }
        Direction::East => {
            tile.x += 1;
            ActionDirection::East
        }
        Direction::West => {
            tile.x -= 1;
            ActionDirection::West
        }
    };
    Some((dir, tile))
}

#[derive(Serialize)]
pub(super) struct Ahead {
    observation: ObservationMetadata,
    direction: ActionDirection,
    tile: Option<Position>,
    objects: Vec<NearbyObject>,
}

pub(super) fn ahead(state: &ApiState, client: &str) -> Result<Ahead, ApiError> {
    let (id, s) = snapshot::resolve(state, client)?;
    let (direction, t) = facing(&s).ok_or_else(|| unavailable(id.pid))?;
    let tile =
        super::movement::validate_destination(id.pid, &s, super::Destination { x: t.x, y: t.y })
            .ok()
            .map(|_| t);
    let objects = s
        .objects
        .iter()
        .flatten()
        .filter(|o| tile.is_some() && o.position() == (t.x, t.y))
        .map(|o| NearbyObject::project(o, Detail::Compact))
        .collect();
    Ok(Ahead {
        observation: ObservationMetadata::from_model(id.pid, &s),
        direction,
        tile,
        objects,
    })
}

#[derive(Serialize)]
pub(super) struct Check {
    observation: ObservationMetadata,
    object_id: u32,
    distance: u32,
    adjacent: bool,
    direction: Option<ActionDirection>,
    pub(super) required_direction: Option<ActionDirection>,
    facing: bool,
    pub(super) stacked: bool,
    pub(super) attackable: bool,
}

pub(super) fn inspect(pid: u32, s: &ClientSnapshot, id: u32) -> Option<Check> {
    if !combat::visible_actor(s, id) {
        return None;
    }
    let distance = navigation::object_distance(s, id)?;
    let here = Position::read(s)?;
    let objects = s.objects.as_ref()?;
    let target = objects.iter().find(|o| o.id() == id)?.position();
    let adjacent = distance == 1;
    let required_direction = navigation::bearing((here.x, here.y), target);
    let direction = facing(s).map(|v| v.0);
    let facing = adjacent && direction == required_direction;
    let stacked = objects
        .iter()
        .any(|o| o.id() != id && o.position() == target && !matches!(o, WorldObject::Item { .. }));
    Some(Check {
        observation: ObservationMetadata::from_model(pid, s),
        object_id: id,
        distance,
        adjacent,
        direction,
        required_direction,
        facing,
        stacked,
        attackable: facing && !stacked,
    })
}

pub(super) fn require(pid: u32, s: &ClientSnapshot, id: u32) -> Result<Check, ApiError> {
    inspect(pid, s, id).ok_or_else(|| {
        ApiError::new(
            StatusCode::CONFLICT,
            "target_unavailable",
            "Expected a visible player or monster other than yourself",
            Some(pid),
        )
    })
}

pub(super) fn check(state: &ApiState, q: Target) -> Result<Check, ApiError> {
    let (identity, s) = snapshot::resolve(state, &q.client)?;
    require(identity.pid, &s, q.object_id.get())
}

pub(super) fn unchanged(a: &ClientSnapshot, b: &ClientSnapshot, id: u32) -> bool {
    let find = |o: &&WorldObject| o.id() == id;
    a.objects
        .iter()
        .flatten()
        .find(find)
        .zip(b.objects.iter().flatten().find(find))
        .is_some_and(|(old, new)| same_actor(old, new) && old.position() == new.position())
}

pub(super) async fn attack(state: &ApiState, q: Attack) -> Result<CommandStatus, ApiError> {
    let (pid, identity, initial) = commands::action_client(state, &q.client)?;
    if let Some(id) = q.object_id.map(NonZeroU32::get) {
        let invalid = || {
            ApiError::new(
                StatusCode::CONFLICT,
                "unsafe_attack_position",
                "Expected the same stationary character and a single intended actor directly ahead",
                Some(pid),
            )
        };
        if !require(pid, &initial, id)?.attackable {
            return Err(invalid());
        }
        let fresh =
            commands::snapshot_for(state, identity, commands::SnapshotFreshness::Fresh).await?;
        if crate::state::prior_character(Some(&initial), &fresh).is_none()
            || Position::read(&initial) != Position::read(&fresh)
            || !unchanged(&initial, &fresh, id)
            || !require(pid, &fresh, id)?.attackable
            || fresh
                .character
                .as_ref()
                .is_none_or(|c| c.is_casting || c.is_walking || c.is_action_restricted)
        {
            return Err(invalid());
        }
    }
    commands::assail::submit(state, identity).await
}
