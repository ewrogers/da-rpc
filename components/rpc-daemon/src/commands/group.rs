use super::*;
use darpc_model::WorldObject;
use darpc_protocol::{GroupCommand, GroupInvitationAction, GroupText};
use rmcp::schemars;

mod open;
pub(crate) use open::set_open;

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct GroupToggleOptions {
    /// Reopen group invitations after leaving or disbanding a current group.
    #[serde(default = "default_leave_open")]
    #[schema(default = true)]
    leave_open: bool,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct GroupInviteOptions {
    /// Player name or visible player object ID.
    #[schema(example = "ZiLo")]
    target: GroupTarget,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema, schemars::JsonSchema)]
#[serde(untagged)]
#[schemars(inline)]
pub(crate) enum GroupTarget {
    Name(#[schemars(length(min = 1, max = darpc_protocol::MAX_GROUP_NAME_LEN))] String),
    Id(#[schemars(range(min = 1))] u32),
}

/// Toggles whether invitations are open, or leaves the current group and reopens them.
#[utoipa::path(post, path = "/clients/{client}/group/toggle", params(("client" = String, Path)), request_body = Option<GroupToggleOptions>, responses((status = 200, body = CommandStatus), (status = 202, body = CommandStatus), (status = 400, body = crate::api::ErrorState), (status = 404, body = crate::api::ErrorState), (status = 409, body = crate::api::ErrorState)))]
pub(crate) async fn toggle(
    State(state): State<ApiState>,
    Path(identifier): Path<String>,
    request: Result<Option<Json<GroupToggleOptions>>, JsonRejection>,
) -> Result<(StatusCode, Json<CommandStatus>), ApiError> {
    let request = request.map_err(|rejection| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            rejection.body_text(),
            None,
        )
    })?;
    let leave_open = request
        .map(|Json(request)| request.leave_open)
        .unwrap_or_else(default_leave_open);
    let (pid, identity, snapshot) = action_client(&state, &identifier)?;
    let guard = state.begin_group_change(identity)?;
    let grouped = snapshot
        .group
        .as_ref()
        .is_some_and(|group| !group.members.is_empty());
    let toggle = ProtocolKind::Group(GroupCommand::Toggle);
    let mut status = execute_action(&state, pid, identity, toggle).await?;
    if grouped && leave_open && status.state == CommandState::Executed {
        status = execute_action(&state, pid, identity, toggle).await?;
    }
    open::refresh_after(&state, identity, &status, guard).await;
    Ok(action_response(status))
}

/// Leave once, without toggling solo invitations or automatically toggling a second time.
pub(crate) async fn leave(
    state: &ApiState,
    identifier: &str,
    confirm_disband: bool,
) -> Result<CommandStatus, ApiError> {
    let (pid, identity, snapshot) = action_client(state, identifier)?;
    let _guard = state.begin_group_change(identity)?;
    let conflict = |code, message| ApiError::new(StatusCode::CONFLICT, code, message, Some(pid));
    let group = snapshot.group.as_ref().ok_or_else(|| {
        conflict(
            "group_unavailable",
            "The current group roster is unavailable",
        )
    })?;
    if group.members.is_empty() {
        return Err(conflict("not_grouped", "The character is already solo"));
    }
    let character = snapshot.character.as_ref();
    let name = character.and_then(|c| c.name.as_deref());
    let me = group
        .members
        .iter()
        .find(|m| name.is_some_and(|n| m.name.eq_ignore_ascii_case(n)))
        .ok_or_else(|| {
            conflict(
                "group_member_unknown",
                "Cannot identify the character on the roster",
            )
        })?;
    // Some valid rosters contain no leader marker. Leaving may disband those groups too.
    if !confirm_disband && (me.is_leader || !group.members.iter().any(|m| m.is_leader)) {
        return Err(conflict(
            "disband_confirmation_required",
            "Leaving may disband the group. Confirm with the user before setting confirm_disband",
        ));
    }

    // A toggle has different effects when solo or leading. Recheck the same instance before sending.
    let current = snapshot_for(state, identity, SnapshotFreshness::Fresh).await?;
    if current.lifecycle != ClientLifecycle::InGame
        || current.character.as_ref().and_then(|c| c.id) != character.and_then(|c| c.id)
        || current.character.as_ref().and_then(|c| c.name.as_deref()) != name
        || current.group.as_ref().map(|g| &g.members) != Some(&group.members)
    {
        return Err(conflict(
            "group_changed",
            "Character or roster changed. Read get_group again",
        ));
    }
    execute_action(
        state,
        pid,
        identity,
        ProtocolKind::Group(GroupCommand::Toggle),
    )
    .await
}

/// Invites a player using the normal client group request.
#[utoipa::path(post, path = "/clients/{client}/group/invite", params(("client" = String, Path)), request_body = GroupInviteOptions, responses((status = 200, body = CommandStatus), (status = 202, body = CommandStatus), (status = 400, body = crate::api::ErrorState), (status = 404, body = crate::api::ErrorState), (status = 409, body = crate::api::ErrorState)))]
pub(crate) async fn invite(
    State(state): State<ApiState>,
    Path(identifier): Path<String>,
    request: Result<Json<GroupInviteOptions>, JsonRejection>,
) -> Result<(StatusCode, Json<CommandStatus>), ApiError> {
    let Json(request) = action_request(request)?;
    send_invitation(&state, &identifier, &request.target)
        .await
        .map(action_response)
}

pub(crate) async fn send_invitation(
    state: &ApiState,
    identifier: &str,
    target: &GroupTarget,
) -> Result<CommandStatus, ApiError> {
    let (pid, identity, snapshot) = action_client(state, identifier)?;
    let name = resolve_player_name(pid, &snapshot, target)?;
    if snapshot
        .character
        .as_ref()
        .and_then(|c| c.name.as_deref())
        .is_some_and(|me| me.eq_ignore_ascii_case(name))
    {
        return Err(bad_request(pid, "a character cannot invite itself"));
    }
    let target = GroupText::new(name)
        .filter(|_| name.trim() == name && !name.chars().any(char::is_control))
        .ok_or_else(|| bad_request(pid, "the player name cannot be sent as a group request"))?;
    execute_action(
        state,
        pid,
        identity,
        ProtocolKind::Group(GroupCommand::Invite(target)),
    )
    .await
}

/// Accepts a currently retained group invitation.
#[utoipa::path(post, path = "/clients/{client}/group/invitations/{invitation_id}/accept", params(("client" = String, Path), ("invitation_id" = u32, Path)), responses((status = 200, body = CommandStatus), (status = 202, body = CommandStatus), (status = 400, body = crate::api::ErrorState), (status = 404, body = crate::api::ErrorState), (status = 409, body = crate::api::ErrorState)))]
pub(crate) async fn accept(
    State(state): State<ApiState>,
    Path((identifier, invitation_id)): Path<(String, u32)>,
) -> Result<(StatusCode, Json<CommandStatus>), ApiError> {
    respond(
        &state,
        &identifier,
        invitation_id,
        GroupInvitationAction::Accept,
    )
    .await
    .map(action_response)
}

/// Declines and closes a currently retained group invitation.
#[utoipa::path(post, path = "/clients/{client}/group/invitations/{invitation_id}/decline", params(("client" = String, Path), ("invitation_id" = u32, Path)), responses((status = 200, body = CommandStatus), (status = 202, body = CommandStatus), (status = 400, body = crate::api::ErrorState), (status = 404, body = crate::api::ErrorState), (status = 409, body = crate::api::ErrorState)))]
pub(crate) async fn decline(
    State(state): State<ApiState>,
    Path((identifier, invitation_id)): Path<(String, u32)>,
) -> Result<(StatusCode, Json<CommandStatus>), ApiError> {
    respond(
        &state,
        &identifier,
        invitation_id,
        GroupInvitationAction::Decline,
    )
    .await
    .map(action_response)
}

pub(crate) async fn respond(
    state: &ApiState,
    identifier: &str,
    invitation_id: u32,
    action: GroupInvitationAction,
) -> Result<CommandStatus, ApiError> {
    if invitation_id == 0 {
        return Err(bad_request(0, "invitation_id must be greater than zero"));
    }
    let (pid, identity, snapshot) = action_client(state, identifier)?;
    let _guard = state.begin_group_change(identity)?;
    let invitation_exists = snapshot.group.as_ref().is_some_and(|group| {
        group
            .invitations
            .iter()
            .any(|invitation| invitation.id == invitation_id)
    });
    if !invitation_exists {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "group_invitation_not_found",
            "the group invitation is no longer open",
            Some(pid),
        ));
    }
    execute_action(
        state,
        pid,
        identity,
        ProtocolKind::Group(GroupCommand::Respond {
            invitation_id,
            action,
        }),
    )
    .await
}

fn resolve_player_name<'a>(
    pid: u32,
    snapshot: &'a GameSnapshot,
    target: &'a GroupTarget,
) -> Result<&'a str, ApiError> {
    let wanted = match target {
        GroupTarget::Name(name) => return Ok(name),
        GroupTarget::Id(0) => return Err(bad_request(pid, "object ID must be greater than zero")),
        GroupTarget::Id(wanted) => wanted,
    };

    let objects = snapshot.objects.as_deref().ok_or_else(|| {
        ApiError::new(
            StatusCode::CONFLICT,
            "objects_unavailable",
            "visible player state is unavailable",
            Some(pid),
        )
    })?;
    let player = objects
        .iter()
        .find(|object| matches!(object, WorldObject::Player { id, .. } if id == wanted));
    let Some(WorldObject::Player { id, name, .. }) = player else {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "player_not_found",
            "the requested player is not visible",
            Some(pid),
        ));
    };
    if snapshot
        .character
        .as_ref()
        .and_then(|character| character.id)
        == Some(*id)
    {
        return Err(bad_request(pid, "a character cannot invite itself"));
    }
    name.as_deref()
        .filter(|name| !name.is_empty())
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::CONFLICT,
                "player_name_unavailable",
                "the visible player does not have a known name",
                Some(pid),
            )
        })
}

fn bad_request(pid: u32, message: impl Into<String>) -> ApiError {
    ApiError::new(
        StatusCode::BAD_REQUEST,
        "invalid_group_request",
        message,
        (pid != 0).then_some(pid),
    )
}

const fn default_leave_open() -> bool {
    true
}
