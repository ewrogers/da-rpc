//! Filter visible objects before projecting optional player profiles.

use super::{ApiError, ApiState, snapshot};
use crate::{
    api::{invalid_object_query, resolve_client},
    state::{Direction, ObservationMetadata, PlayerVisual, WorldObject, WorldObjectKind},
};
use darpc_model::WorldObject as ModelObject;
use rmcp::schemars;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Default, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(inline)]
enum Detail {
    #[default]
    Compact,
    Full,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct NearbyQuery {
    /// PID as a string, or a unique connected in-game character name.
    client: String,
    /// Compact omits player profiles. Full includes cached equipment and legend entries.
    #[serde(default)]
    detail: Detail,
    /// Limit results to these kinds. Omit for all kinds. Also accepts npc for mundane.
    #[schemars(length(min = 1, max = 4))]
    types: Option<Vec<WorldObjectKind>>,
    /// Return only the visible object with this ID.
    object_id: Option<u32>,
    /// Include the local player's object when visible. False excludes a known self ID.
    #[serde(default = "include_self_by_default")]
    include_self: bool,
}

const fn include_self_by_default() -> bool {
    true
}

#[derive(Serialize)]
pub(super) struct NearbyObjects {
    observation: ObservationMetadata,
    objects: Option<Vec<NearbyObject>>,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum NearbyObject {
    Player {
        id: u32,
        name: Option<String>,
        x: i32,
        y: i32,
        direction: Direction,
        is_hidden: bool,
        is_solid: bool,
        visual: Option<PlayerVisual>,
    },
    #[serde(untagged)]
    Standard(WorldObject),
}

impl NearbyQuery {
    fn matches(&self, object: &ModelObject, self_id: Option<u32>) -> bool {
        let is_self = matches!(object, ModelObject::Player { id, .. } if Some(*id) == self_id);
        (self.include_self || !is_self)
            && self.object_id.is_none_or(|id| id == object.id())
            && self
                .types
                .as_ref()
                .is_none_or(|kinds| kinds.contains(&WorldObjectKind::from(object)))
    }

    fn project(&self, object: &ModelObject) -> NearbyObject {
        // Avoid cloning or serializing the inspected equipment and legend in compact mode.
        if matches!(self.detail, Detail::Compact)
            && let ModelObject::Player {
                id,
                name,
                x,
                y,
                direction,
                is_hidden,
                visual,
                ..
            } = object
        {
            return NearbyObject::Player {
                id: *id,
                name: name.clone(),
                x: *x,
                y: *y,
                direction: (*direction).into(),
                is_hidden: *is_hidden,
                is_solid: object.is_solid(),
                visual: visual.as_ref().map(PlayerVisual::from),
            };
        }
        NearbyObject::Standard(WorldObject::from(object))
    }
}

pub(super) fn read(state: &ApiState, query: &NearbyQuery) -> Result<NearbyObjects, ApiError> {
    if query
        .types
        .as_ref()
        .is_some_and(|kinds| !(1..=4).contains(&kinds.len()))
    {
        return Err(invalid_object_query(
            "types must contain one to four object kinds",
        ));
    }
    let registry = state.snapshot();
    let client = resolve_client(&registry, &query.client)?;
    snapshot::connected(client)?;
    let current = snapshot::current(client)?;
    let self_id = current.character.as_ref().and_then(|c| c.id);
    Ok(NearbyObjects {
        observation: ObservationMetadata::from_model(client.pid, current),
        objects: current.objects.as_ref().map(|objects| {
            objects
                .iter()
                .filter(|object| query.matches(object, self_id))
                .map(|object| query.project(object))
                .collect()
        }),
    })
}
