//! Read-only ability checks against one committed snapshot.
use super::{ApiError, ApiState, ability, movement, navigation, snapshot};
use crate::state::{ObservationMetadata, SpellTargetType};
use darpc_protocol::{SpellArguments, SpellTarget};
use rmcp::schemars;
use serde::{Deserialize, Serialize};

#[derive(Serialize)]
struct Entry {
    slot: u8,
    name: Option<String>,
}

#[derive(Serialize)]
pub(super) struct Ready {
    observation: ObservationMetadata,
    skills: Option<Vec<Entry>>,
    spells: Option<Vec<Entry>>,
}

pub(super) fn ready(state: &ApiState, client: &str) -> Result<Ready, ApiError> {
    let (identity, game) = snapshot::resolve(state, client)?;
    let character = game.character.as_ref();
    Ok(Ready {
        observation: ObservationMetadata::from_model(identity.pid, &game),
        skills: character.and_then(|c| c.skillbook.as_ref()).map(|book| {
            book.iter()
                .filter(|s| !s.cooldown.active)
                .map(|s| Entry {
                    slot: s.slot,
                    name: s.name.clone(),
                })
                .collect()
        }),
        spells: character.and_then(|c| c.spellbook.as_ref()).map(|book| {
            book.iter()
                .filter(|s| !s.cooldown.active)
                .map(|s| Entry {
                    slot: s.slot,
                    name: s.name.clone(),
                })
                .collect()
        }),
    })
}

#[derive(Deserialize, schemars::JsonSchema)]
#[schemars(extend("unevaluatedProperties" = false, "allOf" = [{"not": {"required": ["target", "input"]}}]))]
pub(super) struct Check {
    client: String,
    #[serde(flatten)]
    spell: ability::AbilitySelector,
    target: Option<ability::SpellTargetOptions>,
    #[schemars(length(min=1,max=darpc_protocol::MAX_SPELL_INPUT_LEN))]
    input: Option<String>,
    /// Inclusive cardinal tile limit for a targeted spell.
    max_distance: Option<u32>,
}

#[derive(Serialize)]
pub(super) struct Checked {
    observation: ObservationMetadata,
    slot: u8,
    target_type: SpellTargetType,
    object_id: Option<u32>,
    distance: Option<u32>,
    in_range: Option<bool>,
    off_cooldown: bool,
}

pub(super) fn check(state: &ApiState, q: Check) -> Result<Checked, ApiError> {
    let (identity, game) = snapshot::resolve(state, &q.client)?;
    let pid = identity.pid;
    let spell = ability::learned_spell(pid, &game, &q.spell)?;
    let cast = ability::resolve_spell(pid, &game, spell, q.target, q.input.as_deref())?;
    let own = game.character.as_ref().and_then(|c| c.id);
    let (object_id, distance) = match cast.arguments {
        SpellArguments::Target(SpellTarget::Object(id)) => {
            let distance = if Some(id.get()) == own {
                Some(0)
            } else {
                navigation::object_distance(&game, id.get())
            };
            (Some(id.get()), distance)
        }
        SpellArguments::Target(SpellTarget::Tile { x, y }) => {
            let distance = game
                .character
                .as_ref()
                .and_then(|c| c.location.as_ref())
                .and_then(|m| Some(movement::tile_distance(m.x?, m.y?, x, y)));
            (None, distance)
        }
        SpellArguments::None if spell.target_type == darpc_model::SpellTargetType::Target => {
            (own, Some(0))
        }
        _ if q.max_distance.is_some() => {
            return Err(crate::api::invalid_object_query(
                "max_distance requires a targeted spell",
            ));
        }
        _ => (None, None),
    };
    Ok(Checked {
        observation: ObservationMetadata::from_model(pid, &game),
        slot: spell.slot,
        target_type: spell.target_type.into(),
        object_id,
        distance,
        in_range: q.max_distance.zip(distance).map(|(limit, d)| d <= limit),
        off_cooldown: !spell.cooldown.active,
    })
}
