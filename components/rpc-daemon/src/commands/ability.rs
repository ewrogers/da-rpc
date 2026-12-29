use super::*;
use rmcp::schemars;

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
#[schemars(extend("not" = {"required": ["slot", "name"]}))]
pub(crate) enum AbilitySelector {
    Slot {
        /// One-based learned skill or spell slot.
        #[schemars(range(min = 1, max = MAX_SKILL_SLOT))]
        slot: u8,
    },
    Name {
        /// Exact learned name, ignoring ASCII case. Use a slot for duplicate names.
        #[schemars(length(min = 1, max = MAX_SKILL_NAME_BYTES))]
        name: String,
    },
}

const _: () =
    assert!(MAX_SKILL_SLOT == MAX_SPELL_SLOT && MAX_SKILL_NAME_BYTES == MAX_SPELL_NAME_BYTES);

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SkillSlotOptions {
    slot: u8,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SkillNameOptions {
    name: String,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(untagged)]
pub(crate) enum UseSkillOptions {
    Slot(SkillSlotOptions),
    Name(SkillNameOptions),
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema, schemars::JsonSchema)]
#[serde(untagged)]
#[schemars(inline)]
pub(crate) enum SpellTargetOptions {
    Name(#[schemars(length(min = 1, max = MAX_SPELL_NAME_BYTES))] String),
    Id(#[schemars(range(min = 1))] u32),
    Tile(Destination),
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CastSpellBySlot {
    slot: u8,
    #[serde(default)]
    target: Option<SpellTargetOptions>,
    #[serde(default)]
    input: Option<String>,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CastSpellByName {
    name: String,
    #[serde(default)]
    target: Option<SpellTargetOptions>,
    #[serde(default)]
    input: Option<String>,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(untagged)]
pub(crate) enum CastSpellOptions {
    Slot(CastSpellBySlot),
    Name(CastSpellByName),
}

#[utoipa::path(
    post,
    path = "/clients/{client}/skills/use",
    params(("client" = String, Path, description = "Process ID or current in-game character name")),
    request_body(
        content = UseSkillOptions,
        example = json!({"name": "Assail"})
    ),
    responses(
        (status = 200, description = "The normal client skill activation routine completed or reported a local rejection", body = CommandStatus),
        (status = 202, description = "The skill command was accepted and remains pending", body = CommandStatus),
        (status = 400, description = "The selector body, slot, or name was invalid", body = crate::api::ErrorState),
        (status = 404, description = "The client or selected learned skill was not found", body = crate::api::ErrorState),
        (status = 409, description = "The client is not in game or its skillbook is unavailable", body = crate::api::ErrorState),
        (status = 429, description = "A bounded command queue is full", body = crate::api::ErrorState),
        (status = 503, description = "The client command path is unavailable", body = crate::api::ErrorState),
        (status = 504, description = "The daemon command route timed out", body = crate::api::ErrorState)
    )
)]
pub(crate) async fn use_skill(
    State(state): State<ApiState>,
    Path(identifier): Path<String>,
    request: Result<Json<UseSkillOptions>, JsonRejection>,
) -> Result<(StatusCode, Json<CommandStatus>), ApiError> {
    let Json(request) = action_request(request)?;
    let selector = match request {
        UseSkillOptions::Slot(options) => AbilitySelector::Slot { slot: options.slot },
        UseSkillOptions::Name(options) => AbilitySelector::Name { name: options.name },
    };
    activate_skill(&state, &identifier, &selector)
        .await
        .map(action_response)
}

pub(crate) async fn activate_skill(
    state: &ApiState,
    identifier: &str,
    selector: &AbilitySelector,
) -> Result<CommandStatus, ApiError> {
    let (pid, identity, snapshot) = action_client(state, identifier)?;
    let skill = learned_skill(pid, &snapshot, selector)?;
    let slot = SkillSlot::new(skill.slot).ok_or_else(|| {
        ApiError::new(
            StatusCode::CONFLICT,
            "invalid_skillbook",
            "the retained skillbook contains an invalid slot",
            Some(pid),
        )
    })?;
    execute_action(state, pid, identity, ProtocolKind::UseSkill(slot)).await
}

#[utoipa::path(post, path = "/clients/{client}/skills/swap", params(("client" = String, Path)), request_body = SwapSlotsOptions, responses((status = 200, body = CommandStatus), (status = 202, body = CommandStatus), (status = 400, body = crate::api::ErrorState), (status = 404, body = crate::api::ErrorState), (status = 409, body = crate::api::ErrorState)))]
pub(crate) async fn swap_skills(
    State(state): State<ApiState>,
    Path(identifier): Path<String>,
    request: Result<Json<SwapSlotsOptions>, JsonRejection>,
) -> Result<(StatusCode, Json<CommandStatus>), ApiError> {
    let Json(request) = action_request(request)?;
    let (pid, identity, snapshot) = action_client(&state, &identifier)?;
    let skills = snapshot
        .character
        .as_ref()
        .and_then(|character| character.skillbook.as_deref())
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::CONFLICT,
                "skillbook_unavailable",
                "skillbook is unavailable",
                Some(pid),
            )
        })?;
    let (source, destination) = resolve_slot_swap(pid, skills, &request, "skill", MAX_SKILL_SLOT)?;
    submit_action(
        &state,
        pid,
        identity,
        ProtocolKind::SwapSlots(SlotSwap::Skillbook {
            source: SkillSlot::new(source).expect("validated skill slot"),
            destination: SkillSlot::new(destination).expect("validated skill slot"),
        }),
    )
    .await
}

#[utoipa::path(
    post,
    path = "/clients/{client}/spells/cast",
    params(("client" = String, Path, description = "Process ID or current in-game character name")),
    request_body(
        content = CastSpellOptions,
        example = json!({"name": "Beag Ioc", "target": "Eidolon"})
    ),
    responses(
        (status = 200, description = "The native spell cast was started or submitted immediately", body = CommandStatus),
        (status = 202, description = "The spell command was accepted and remains pending", body = CommandStatus),
        (status = 400, description = "The spell selector, argument shape, input, or tile was invalid", body = crate::api::ErrorState),
        (status = 404, description = "The client, learned spell, or requested target was not found", body = crate::api::ErrorState),
        (status = 409, description = "The client is not in game or required state is unavailable", body = crate::api::ErrorState),
        (status = 429, description = "A bounded command queue is full", body = crate::api::ErrorState),
        (status = 503, description = "The client command path is unavailable", body = crate::api::ErrorState),
        (status = 504, description = "The daemon command route timed out", body = crate::api::ErrorState)
    )
)]
pub(crate) async fn cast_spell(
    State(state): State<ApiState>,
    Path(identifier): Path<String>,
    request: Result<Json<CastSpellOptions>, JsonRejection>,
) -> Result<(StatusCode, Json<CommandStatus>), ApiError> {
    let Json(request) = action_request(request)?;
    let (selector, target, input) = match request {
        CastSpellOptions::Slot(o) => (AbilitySelector::Slot { slot: o.slot }, o.target, o.input),
        CastSpellOptions::Name(o) => (AbilitySelector::Name { name: o.name }, o.target, o.input),
    };
    start_spell(
        &state,
        &identifier,
        &selector,
        target,
        input.as_deref(),
        MAX_COMMAND_WAIT_MS,
    )
    .await
    .map(action_response)
}

pub(crate) async fn start_spell(
    state: &ApiState,
    identifier: &str,
    selector: &AbilitySelector,
    target: Option<SpellTargetOptions>,
    input: Option<&str>,
    wait_ms: u16,
) -> Result<CommandStatus, ApiError> {
    let (pid, identity, snapshot) = action_client(state, identifier)?;
    let cast = resolve_spell(pid, &snapshot, selector, target, input)?;
    execute_action_with_wait(state, pid, identity, ProtocolKind::CastSpell(cast), wait_ms).await
}

#[utoipa::path(post, path = "/clients/{client}/spells/swap", params(("client" = String, Path)), request_body = SwapSlotsOptions, responses((status = 200, body = CommandStatus), (status = 202, body = CommandStatus), (status = 400, body = crate::api::ErrorState), (status = 404, body = crate::api::ErrorState), (status = 409, body = crate::api::ErrorState)))]
pub(crate) async fn swap_spells(
    State(state): State<ApiState>,
    Path(identifier): Path<String>,
    request: Result<Json<SwapSlotsOptions>, JsonRejection>,
) -> Result<(StatusCode, Json<CommandStatus>), ApiError> {
    let Json(request) = action_request(request)?;
    let (pid, identity, snapshot) = action_client(&state, &identifier)?;
    let spells = snapshot
        .character
        .as_ref()
        .and_then(|character| character.spellbook.as_deref())
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::CONFLICT,
                "spellbook_unavailable",
                "spellbook is unavailable",
                Some(pid),
            )
        })?;
    let (source, destination) = resolve_slot_swap(pid, spells, &request, "spell", MAX_SPELL_SLOT)?;
    submit_action(
        &state,
        pid,
        identity,
        ProtocolKind::SwapSlots(SlotSwap::Spellbook {
            source: SpellSlot::new(source).expect("validated spell slot"),
            destination: SpellSlot::new(destination).expect("validated spell slot"),
        }),
    )
    .await
}

pub(crate) fn learned_skill<'a>(
    pid: u32,
    snapshot: &'a GameSnapshot,
    request: &AbilitySelector,
) -> Result<&'a Skill, ApiError> {
    let skills = snapshot
        .character
        .as_ref()
        .and_then(|character| character.skillbook.as_ref())
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::CONFLICT,
                "skillbook_unavailable",
                "the client's current skillbook is unavailable",
                Some(pid),
            )
        })?;
    match request {
        AbilitySelector::Slot { slot } => {
            let slot = SkillSlot::new(*slot).ok_or_else(|| {
                ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_skill_slot",
                    format!("slot must be from 1 through {MAX_SKILL_SLOT}"),
                    Some(pid),
                )
            })?;
            skills
                .iter()
                .find(|skill| skill.slot == slot.get())
                .ok_or_else(|| skill_not_found(pid))
        }
        AbilitySelector::Name { name: requested } => {
            if requested.trim().is_empty() || requested.len() > MAX_SKILL_NAME_BYTES {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_skill_name",
                    format!("name must contain from 1 through {MAX_SKILL_NAME_BYTES} bytes"),
                    Some(pid),
                ));
            }
            let mut matches = skills.iter().filter(|skill| {
                skill
                    .name
                    .as_deref()
                    .is_some_and(|name| name.eq_ignore_ascii_case(requested))
            });
            let skill = matches.next().ok_or_else(|| skill_not_found(pid))?;
            if matches.next().is_some() {
                return Err(ApiError::new(
                    StatusCode::CONFLICT,
                    "ambiguous_skill_name",
                    "more than one learned skill has that case-insensitive name",
                    Some(pid),
                ));
            }
            Ok(skill)
        }
    }
}

fn skill_not_found(pid: u32) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        "skill_not_found",
        "the selected skill is not currently learned",
        Some(pid),
    )
}

pub(crate) fn learned_spell<'a>(
    pid: u32,
    snapshot: &'a GameSnapshot,
    request: &AbilitySelector,
) -> Result<&'a Spell, ApiError> {
    let spells = snapshot
        .character
        .as_ref()
        .and_then(|character| character.spellbook.as_ref())
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::CONFLICT,
                "spellbook_unavailable",
                "the client's current spellbook is unavailable",
                Some(pid),
            )
        })?;
    match request {
        AbilitySelector::Slot { slot } => {
            let slot = SpellSlot::new(*slot).ok_or_else(|| {
                ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_spell_slot",
                    format!("slot must be from 1 through {MAX_SPELL_SLOT}"),
                    Some(pid),
                )
            })?;
            spells
                .iter()
                .find(|spell| spell.slot == slot.get())
                .ok_or_else(|| spell_not_found(pid))
        }
        AbilitySelector::Name { name: requested } => {
            validate_spell_name(pid, requested)?;
            let mut matches = spells.iter().filter(|spell| {
                spell
                    .name
                    .as_deref()
                    .is_some_and(|name| name.eq_ignore_ascii_case(requested))
            });
            let spell = matches.next().ok_or_else(|| spell_not_found(pid))?;
            if matches.next().is_some() {
                return Err(ApiError::new(
                    StatusCode::CONFLICT,
                    "ambiguous_spell_name",
                    "more than one learned spell has that case-insensitive name",
                    Some(pid),
                ));
            }
            Ok(spell)
        }
    }
}

fn resolve_spell(
    pid: u32,
    snapshot: &GameSnapshot,
    selector: &AbilitySelector,
    target: Option<SpellTargetOptions>,
    input: Option<&str>,
) -> Result<SpellCast, ApiError> {
    let spell = learned_spell(pid, snapshot, selector)?;
    let slot = SpellSlot::new(spell.slot).ok_or_else(|| {
        ApiError::new(
            StatusCode::CONFLICT,
            "invalid_spellbook",
            "the retained spellbook contains an invalid slot",
            Some(pid),
        )
    })?;
    let arguments = match spell.target_type {
        ModelSpellTargetType::None if target.is_none() && input.is_none() => SpellArguments::None,
        ModelSpellTargetType::TextInput if target.is_none() => {
            let input = input.ok_or_else(|| invalid_spell_arguments(pid, "input is required"))?;
            let input = SpellInput::new(input).ok_or_else(|| {
                invalid_spell_arguments(
                    pid,
                    format!("input must contain from 1 through {MAX_SPELL_INPUT_LEN} ASCII bytes"),
                )
            })?;
            SpellArguments::Input(input)
        }
        ModelSpellTargetType::Target if input.is_none() => target
            .map_or(Ok(SpellArguments::None), |target| {
                resolve_spell_target(pid, snapshot, target).map(SpellArguments::Target)
            })?,
        ModelSpellTargetType::Unknown(_) => {
            return Err(invalid_spell_arguments(
                pid,
                "this spell uses a numeric or unsupported argument type",
            ));
        }
        _ => {
            return Err(invalid_spell_arguments(
                pid,
                "the supplied target or input does not match this spell's argument type",
            ));
        }
    };
    Ok(SpellCast { slot, arguments })
}

fn resolve_spell_target(
    pid: u32,
    snapshot: &GameSnapshot,
    target: SpellTargetOptions,
) -> Result<SpellTarget, ApiError> {
    match target {
        SpellTargetOptions::Tile(tile) => {
            validate_destination(pid, snapshot, tile)?;
            Ok(SpellTarget::Tile {
                x: tile.x,
                y: tile.y,
            })
        }
        SpellTargetOptions::Id(id) => {
            let id = NonZeroU32::new(id).ok_or_else(|| {
                ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_spell_target",
                    "target object ID must be greater than zero",
                    Some(pid),
                )
            })?;
            object_target(snapshot, id.get())
                .then_some(SpellTarget::Object(id))
                .ok_or_else(|| target_not_found(pid))
        }
        SpellTargetOptions::Name(name) => {
            if name.trim().is_empty() || name.len() > MAX_SPELL_NAME_BYTES {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_spell_target_name",
                    format!("target name must contain from 1 through {MAX_SPELL_NAME_BYTES} bytes"),
                    Some(pid),
                ));
            }
            let id = named_target(snapshot, &name).ok_or_else(|| target_not_found(pid))?;
            NonZeroU32::new(id)
                .map(SpellTarget::Object)
                .ok_or_else(|| target_not_found(pid))
        }
    }
}

fn named_target(snapshot: &GameSnapshot, requested: &str) -> Option<u32> {
    let character = snapshot.character.as_ref()?;
    let (self_x, self_y) = character
        .location
        .as_ref()?
        .x
        .zip(character.location.as_ref()?.y)?;
    let objects = snapshot.objects.as_deref().unwrap_or_default();
    let player = objects
        .iter()
        .filter_map(|object| match object {
            WorldObject::Player { id, name, x, y, .. }
                if name
                    .as_deref()
                    .is_some_and(|name| name.eq_ignore_ascii_case(requested)) =>
            {
                Some((*id, tile_distance(self_x, self_y, *x, *y)))
            }
            _ => None,
        })
        .chain(
            character
                .id
                .zip(character.name.as_deref())
                .and_then(|(id, name)| name.eq_ignore_ascii_case(requested).then_some((id, 0))),
        )
        .min_by_key(|(id, distance)| (*distance, *id));
    if let Some((id, _)) = player {
        return Some(id);
    }
    objects
        .iter()
        .filter_map(|object| match object {
            WorldObject::Creature {
                id,
                kind: CreatureKind::Npc,
                name,
                x,
                y,
                ..
            } if name
                .as_deref()
                .is_some_and(|name| name.eq_ignore_ascii_case(requested)) =>
            {
                Some((*id, tile_distance(self_x, self_y, *x, *y)))
            }
            _ => None,
        })
        .min_by_key(|(id, distance)| (*distance, *id))
        .map(|(id, _)| id)
}

fn object_target(snapshot: &GameSnapshot, requested_id: u32) -> bool {
    let Some(character) = snapshot.character.as_ref() else {
        return false;
    };
    if character.id == Some(requested_id) {
        return true;
    }
    snapshot
        .objects
        .as_ref()
        .is_some_and(|objects| objects.iter().any(|object| object.id() == requested_id))
}

const fn tile_distance(left_x: i32, left_y: i32, right_x: i32, right_y: i32) -> u32 {
    left_x
        .abs_diff(right_x)
        .saturating_add(left_y.abs_diff(right_y))
}

fn validate_spell_name(pid: u32, name: &str) -> Result<(), ApiError> {
    if name.trim().is_empty() || name.len() > MAX_SPELL_NAME_BYTES {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_spell_name",
            format!("name must contain from 1 through {MAX_SPELL_NAME_BYTES} bytes"),
            Some(pid),
        ));
    }
    Ok(())
}

fn spell_not_found(pid: u32) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        "spell_not_found",
        "the selected spell is not currently learned",
        Some(pid),
    )
}

fn target_not_found(pid: u32) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        "spell_target_not_found",
        "the selected player or NPC is not currently available",
        Some(pid),
    )
}

fn invalid_spell_arguments(pid: u32, message: impl Into<String>) -> ApiError {
    ApiError::new(
        StatusCode::BAD_REQUEST,
        "invalid_spell_arguments",
        message.into(),
        Some(pid),
    )
}
