use super::*;
use darpc_model::{CreatureKind, DialogInteraction, WorldObject};
use darpc_protocol::{DialogAction, DialogCommand, DialogText};
use rmcp::schemars;

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct InteractOptions {
    /// Visible Mundane name or object ID.
    #[schema(example = "Beggar")]
    target: ObjectTarget,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema, schemars::JsonSchema)]
#[serde(untagged)]
#[schemars(inline)]
pub(crate) enum ObjectTarget {
    Name(String),
    Id(u32),
}

impl ObjectTarget {
    pub(crate) fn valid_speaker(&self) -> bool {
        match self {
            Self::Name(name) => !name.trim().is_empty() && name.len() <= 255,
            Self::Id(id) => *id != 0,
        }
    }

    pub(crate) fn matches_speaker(&self, page: &darpc_model::DialogState) -> bool {
        match self {
            Self::Name(name) => page
                .speaker
                .name
                .as_deref()
                .is_some_and(|n| n.eq_ignore_ascii_case(name)),
            Self::Id(id) => *id == page.target.id,
        }
    }
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DialogSelectOptions {
    /// Revision from the current dialog state.
    #[schema(example = 7)]
    revision: u32,
    /// Row index from the current interaction. Item indexes span all categories and pages.
    #[schema(example = 0)]
    index: u16,
    /// Item quantity. Defaults to one; larger values require available_quantity.
    #[schema(example = 1)]
    #[serde(default = "one")]
    quantity: u8,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DialogInputOptions {
    /// Revision from the current dialog state.
    #[schema(example = 7)]
    revision: u32,
    /// Nonempty ASCII answer within the current prompt's byte limit.
    #[schema(example = "ZiLo")]
    input: String,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DialogRevisionOptions {
    /// Revision from the current dialog state.
    #[schema(example = 7)]
    revision: u32,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum DialogResponse {
    /// Choose a row by its original zero-based index.
    Select {
        index: u16,
        /// Defaults to one. Check available_quantity before selecting more.
        #[serde(default = "one")]
        #[schemars(range(min = 1))]
        quantity: u8,
    },
    /// Answer a text prompt with ASCII text within the page's byte limit.
    Input {
        #[schemars(length(min = 1, max = darpc_protocol::MAX_DIALOG_INPUT_LEN))]
        input: String,
    },
    Previous {},
    Next {},
    Close {},
}

/// Starts a conversation with a visible Mundane through the native client.
#[utoipa::path(post, path = "/clients/{client}/interact", params(("client" = String, Path)), request_body = InteractOptions, responses((status = 200, body = CommandStatus), (status = 202, body = CommandStatus), (status = 400, body = crate::api::ErrorState), (status = 409, body = crate::api::ErrorState)))]
pub(crate) async fn interact(
    State(state): State<ApiState>,
    Path(identifier): Path<String>,
    request: Result<Json<InteractOptions>, JsonRejection>,
) -> Result<(StatusCode, Json<CommandStatus>), ApiError> {
    let Json(request) = action_request(request)?;
    start_conversation(&state, &identifier, request.target)
        .await
        .map(action_response)
}

pub(crate) async fn start_conversation(
    state: &ApiState,
    identifier: &str,
    target: ObjectTarget,
) -> Result<CommandStatus, ApiError> {
    let (pid, identity, snapshot) = action_client(state, identifier)?;
    let id = resolve_target(pid, &snapshot, &target)?;
    execute_action(state, pid, identity, ProtocolKind::Interact(id)).await
}

/// Selects a zero-based row from the current dialog.
#[utoipa::path(post, path = "/clients/{client}/dialog/select", params(("client" = String, Path)), request_body = DialogSelectOptions, responses((status = 200, body = CommandStatus), (status = 202, body = CommandStatus), (status = 400, body = crate::api::ErrorState), (status = 409, body = crate::api::ErrorState)))]
pub(crate) async fn select(
    State(state): State<ApiState>,
    Path(identifier): Path<String>,
    request: Result<Json<DialogSelectOptions>, JsonRejection>,
) -> Result<(StatusCode, Json<CommandStatus>), ApiError> {
    let Json(request) = action_request(request)?;
    let response = DialogResponse::Select {
        index: request.index,
        quantity: request.quantity,
    };
    respond(&state, &identifier, request.revision, response)
        .await
        .map(action_response)
}

/// Submits text to the current dialog prompt.
#[utoipa::path(post, path = "/clients/{client}/dialog/input", params(("client" = String, Path)), request_body = DialogInputOptions, responses((status = 200, body = CommandStatus), (status = 202, body = CommandStatus), (status = 400, body = crate::api::ErrorState), (status = 409, body = crate::api::ErrorState)))]
pub(crate) async fn input(
    State(state): State<ApiState>,
    Path(identifier): Path<String>,
    request: Result<Json<DialogInputOptions>, JsonRejection>,
) -> Result<(StatusCode, Json<CommandStatus>), ApiError> {
    let Json(request) = action_request(request)?;
    let response = DialogResponse::Input {
        input: request.input,
    };
    respond(&state, &identifier, request.revision, response)
        .await
        .map(action_response)
}

/// Navigates to the previous pursuit page when available.
#[utoipa::path(post, path = "/clients/{client}/dialog/previous", params(("client" = String, Path)), request_body = DialogRevisionOptions, responses((status = 200, body = CommandStatus), (status = 202, body = CommandStatus), (status = 400, body = crate::api::ErrorState), (status = 409, body = crate::api::ErrorState)))]
pub(crate) async fn previous(
    State(state): State<ApiState>,
    Path(identifier): Path<String>,
    request: Result<Json<DialogRevisionOptions>, JsonRejection>,
) -> Result<(StatusCode, Json<CommandStatus>), ApiError> {
    let Json(request) = action_request(request)?;
    respond(
        &state,
        &identifier,
        request.revision,
        DialogResponse::Previous {},
    )
    .await
    .map(action_response)
}

/// Navigates to the next pursuit page when available.
#[utoipa::path(post, path = "/clients/{client}/dialog/next", params(("client" = String, Path)), request_body = DialogRevisionOptions, responses((status = 200, body = CommandStatus), (status = 202, body = CommandStatus), (status = 400, body = crate::api::ErrorState), (status = 409, body = crate::api::ErrorState)))]
pub(crate) async fn next(
    State(state): State<ApiState>,
    Path(identifier): Path<String>,
    request: Result<Json<DialogRevisionOptions>, JsonRejection>,
) -> Result<(StatusCode, Json<CommandStatus>), ApiError> {
    let Json(request) = action_request(request)?;
    respond(
        &state,
        &identifier,
        request.revision,
        DialogResponse::Next {},
    )
    .await
    .map(action_response)
}

/// Closes the current dialog through its native client action.
#[utoipa::path(post, path = "/clients/{client}/dialog/close", params(("client" = String, Path)), request_body = DialogRevisionOptions, responses((status = 200, body = CommandStatus), (status = 202, body = CommandStatus), (status = 400, body = crate::api::ErrorState), (status = 409, body = crate::api::ErrorState)))]
pub(crate) async fn close(
    State(state): State<ApiState>,
    Path(identifier): Path<String>,
    request: Result<Json<DialogRevisionOptions>, JsonRejection>,
) -> Result<(StatusCode, Json<CommandStatus>), ApiError> {
    let Json(request) = action_request(request)?;
    respond(
        &state,
        &identifier,
        request.revision,
        DialogResponse::Close {},
    )
    .await
    .map(action_response)
}

pub(crate) async fn respond(
    state: &ApiState,
    identifier: &str,
    revision: u32,
    response: DialogResponse,
) -> Result<CommandStatus, ApiError> {
    let (_, identity, snapshot) = action_client(state, identifier)?;
    respond_on(state, identity, &snapshot, revision, response).await
}

/// Bind the next merchant action to the same client, character and complete dialog.
pub(crate) async fn refresh_reviewed(
    state: &ApiState,
    identity: ClientIdentity,
    reviewed: &GameSnapshot,
) -> Result<Box<GameSnapshot>, ApiError> {
    let fresh = snapshot_for(state, identity, SnapshotFreshness::Fresh).await?;
    if fresh.lifecycle != ClientLifecycle::InGame
        || crate::state::prior_character(Some(reviewed), &fresh).is_none()
        || reviewed.dialog.is_none()
        || fresh.dialog != reviewed.dialog
    {
        return Err(conflict(
            identity.pid,
            "stale_dialog",
            "Read the current merchant page and check the action again",
        ));
    }
    Ok(fresh)
}

/// Keep the reviewed merchant, character and any selected item bound to the same client.
/// The native selection also checks the revision and quantity on execution.
pub(crate) async fn select_reviewed(
    state: &ApiState,
    identity: ClientIdentity,
    reviewed: &GameSnapshot,
    index: u16,
    quantity: u8,
    cost: u64,
    item: Option<&InventoryItem>,
) -> Result<CommandStatus, ApiError> {
    let pid = identity.pid;
    let fresh = refresh_reviewed(state, identity, reviewed).await?;
    let (Some(page), Some(character)) = (&fresh.dialog, &fresh.character) else {
        return Err(conflict(pid, "stale_dialog", "Merchant page unavailable"));
    };
    if let Some(item) = item
        && crate::dialog::merchant::slot_item(&fresh, item.slot) != Some(item)
    {
        return Err(conflict(
            pid,
            "stale_item",
            "The selected inventory item changed",
        ));
    }
    if u64::from(character.gold) < cost {
        return Err(conflict(
            pid,
            "insufficient_gold",
            "The cost exceeds carried gold",
        ));
    }
    respond_on(
        state,
        identity,
        &fresh,
        page.revision,
        DialogResponse::Select { index, quantity },
    )
    .await
}

pub(crate) async fn respond_on(
    state: &ApiState,
    identity: ClientIdentity,
    snapshot: &GameSnapshot,
    revision: u32,
    response: DialogResponse,
) -> Result<CommandStatus, ApiError> {
    let pid = identity.pid;
    let allow_pending = matches!(response, DialogResponse::Close {});
    let page = dialog(pid, snapshot, revision, allow_pending)?;
    let action = match response {
        DialogResponse::Select { index, quantity } => {
            if quantity == 0 || !valid_selection(&page.interaction, index, quantity) {
                return Err(bad_request(
                    pid,
                    "index or quantity is invalid for the current dialog",
                ));
            }
            DialogAction::Select { index, quantity }
        }
        DialogResponse::Input { input } => {
            let DialogInteraction::Input(prompt) = &page.interaction else {
                return Err(bad_request(
                    pid,
                    "the current dialog does not accept text input",
                ));
            };
            if input.is_empty()
                || input.len() > usize::from(prompt.maximum_bytes)
                || input.as_bytes().contains(&0)
            {
                return Err(bad_request(
                    pid,
                    "input is empty or exceeds the current dialog limit",
                ));
            }
            let text = DialogText::new(&input)
                .ok_or_else(|| bad_request(pid, "input is invalid for a client dialog"))?;
            DialogAction::Input(text)
        }
        DialogResponse::Previous {} if page.navigation.previous => DialogAction::Previous,
        DialogResponse::Next {} if page.navigation.next => DialogAction::Next,
        DialogResponse::Previous {} | DialogResponse::Next {} => {
            return Err(bad_request(pid, "the requested navigation is unavailable"));
        }
        DialogResponse::Close {} if page.navigation.close => DialogAction::Close,
        DialogResponse::Close {} => {
            return Err(bad_request(pid, "the current dialog cannot be closed"));
        }
    };
    execute_action(
        state,
        pid,
        identity,
        ProtocolKind::Dialog(DialogCommand { revision, action }),
    )
    .await
}

fn dialog(
    pid: u32,
    snapshot: &GameSnapshot,
    revision: u32,
    allow_pending: bool,
) -> Result<&darpc_model::DialogState, ApiError> {
    let dialog = snapshot
        .dialog
        .as_ref()
        .ok_or_else(|| conflict(pid, "dialog_unavailable", "no NPC dialog is currently open"))?;
    if dialog.revision != revision {
        return Err(conflict(
            pid,
            "stale_dialog",
            "the dialog changed after the supplied revision",
        ));
    }
    if dialog.response_pending && !allow_pending {
        return Err(conflict(
            pid,
            "dialog_pending",
            "the current dialog is waiting for the server",
        ));
    }
    Ok(dialog)
}

fn valid_selection(interaction: &DialogInteraction, index: u16, quantity: u8) -> bool {
    match interaction {
        DialogInteraction::Choices(values) => values.iter().any(|value| value.index == index),
        DialogInteraction::Items(values) => {
            crate::dialog::valid_item_selection(values, index, quantity)
        }
        DialogInteraction::Inventory(values)
        | DialogInteraction::Spells(values)
        | DialogInteraction::Skills(values) => values.iter().any(|value| value.index == index),
        _ => false,
    }
}

fn resolve_target(
    pid: u32,
    snapshot: &GameSnapshot,
    target: &ObjectTarget,
) -> Result<NonZeroU32, ApiError> {
    let objects = snapshot.objects.as_deref().unwrap_or_default();
    let object = match target {
        ObjectTarget::Id(id) => objects.iter().find(|value| value.id() == *id && matches!(value, WorldObject::Creature { kind: CreatureKind::Npc, .. })),
        ObjectTarget::Name(name) => objects.iter().find(|value| matches!(value, WorldObject::Creature { kind: CreatureKind::Npc, name: Some(actual), .. } if actual.eq_ignore_ascii_case(name))),
    }.ok_or_else(|| bad_request(pid, "the target mundane is not visible"))?;
    NonZeroU32::new(object.id())
        .ok_or_else(|| bad_request(pid, "the target has an invalid object ID"))
}

fn bad_request(pid: u32, message: &str) -> ApiError {
    ApiError::new(
        StatusCode::BAD_REQUEST,
        "invalid_dialog_action",
        message,
        Some(pid),
    )
}
fn conflict(pid: u32, code: &'static str, message: &str) -> ApiError {
    ApiError::new(StatusCode::CONFLICT, code, message, Some(pid))
}
const fn one() -> u8 {
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn item_selection_uses_original_indexes_and_only_accepts_supported_quantities() {
        let mut item = darpc_model::DialogItem {
            index: 299,
            sprite: 1,
            color: 0,
            name: Some("Item".into()),
            description: None,
            value: None,
            available_quantity: None,
        };
        let ordinary = DialogInteraction::Items(vec![item.clone()]);
        assert!(valid_selection(&ordinary, 299, 1));
        assert!(!valid_selection(&ordinary, 0, 1));
        assert!(!valid_selection(&ordinary, 299, 2));
        item.available_quantity = Some(3);
        let extended = DialogInteraction::Items(vec![item]);
        assert!(valid_selection(&extended, 299, 3));
        assert!(!valid_selection(&extended, 299, 4));
    }
}
