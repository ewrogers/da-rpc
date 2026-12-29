//! The game offers one toggle for invitations, leaving and disbanding.
//! Read the server's own roster before deciding whether it is safe to send it.

use super::*;
use tokio::sync::OwnedMutexGuard;

#[derive(Serialize)]
#[serde(untagged)]
pub(crate) enum OpenResult {
    Unchanged {
        pid: u32,
        instance_id: String,
        state: &'static str,
        is_group_open: bool,
        confirmed: bool,
    },
    Submitted {
        #[serde(flatten)]
        status: CommandStatus,
        is_group_open: Option<bool>,
        confirmed: bool,
    },
}

impl OpenResult {
    pub(crate) fn is_error(&self) -> bool {
        matches!(self, Self::Submitted { status, confirmed, .. }
            if status.is_error() || (status.state == CommandState::Executed && !confirmed))
    }
}

pub(crate) async fn set_open(
    state: &ApiState,
    identifier: &str,
    open: bool,
) -> Result<OpenResult, ApiError> {
    let (pid, identity, initial) = action_client(state, identifier)?;
    let guard = state.begin_group_change(identity)?;
    require_solo(pid, &initial)?;
    let current = refresh(state, identity, initial.updated_tick_ms).await?;
    if !same_character(&initial, &current) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "group_changed",
            "The character changed during the group check",
            Some(pid),
        ));
    }
    let setting = require_solo(pid, &current)?.is_group_open.ok_or_else(|| {
        ApiError::new(
            StatusCode::CONFLICT,
            "group_setting_unknown",
            "The server has not confirmed the invitation setting",
            Some(pid),
        )
    })?;
    if setting == open {
        return Ok(OpenResult::Unchanged {
            pid,
            instance_id: hex(&identity.dll_instance_id),
            state: "already_set",
            is_group_open: setting,
            confirmed: true,
        });
    }
    let status = execute_action(
        state,
        pid,
        identity,
        ProtocolKind::Group(GroupCommand::Toggle),
    )
    .await?;
    let is_group_open = refresh_after(state, identity, &status, guard)
        .await
        .filter(|s| same_character(&current, s))
        .and_then(|s| s.group)
        .filter(|g| g.members.is_empty())
        .and_then(|g| g.is_group_open);
    Ok(OpenResult::Submitted {
        status,
        is_group_open,
        confirmed: is_group_open == Some(open),
    })
}

fn require_solo(pid: u32, snapshot: &GameSnapshot) -> Result<&darpc_model::GroupState, ApiError> {
    let group = snapshot.group.as_ref().ok_or_else(|| {
        ApiError::new(
            StatusCode::CONFLICT,
            "group_unavailable",
            "The group roster is unavailable",
            Some(pid),
        )
    })?;
    if !group.members.is_empty() {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "already_grouped",
            "Changing invitations while grouped would leave or disband the group",
            Some(pid),
        ));
    }
    Ok(group)
}

fn same_character(before: &GameSnapshot, after: &GameSnapshot) -> bool {
    after.lifecycle == ClientLifecycle::InGame
        && before.world_generation == after.world_generation
        && before
            .character
            .as_ref()
            .zip(after.character.as_ref())
            .is_some_and(|(a, b)| {
                a.id.is_some_and(|id| id != 0) && a.id == b.id && a.name == b.name
            })
}

// A fresh local capture alone still contains the previous setting. The legend
// command requests the server's self-look, which also updates the group tracker.
async fn refresh(
    state: &ApiState,
    identity: ClientIdentity,
    after: u32,
) -> Result<Box<GameSnapshot>, ApiError> {
    let pid = identity.pid;
    for attempt in 0..2 {
        let (request, _) = legend::request(state, pid, identity).await?;
        // The client can reuse a completed request for one second. A request
        // queued before the toggle cannot confirm it, even if it finished later.
        // Treat the same millisecond as ambiguous and allow the client clock to wrap.
        if (1..0x8000_0000).contains(&request.enqueued_tick_ms.wrapping_sub(after)) {
            return snapshot_for(state, identity, SnapshotFreshness::Fresh).await;
        }
        if attempt == 0 {
            tokio::time::sleep(Duration::from_millis(1_050)).await;
        }
    }
    Err(ApiError::new(
        StatusCode::CONFLICT,
        "group_refresh_stale",
        "The server profile predates the group check",
        Some(pid),
    ))
}

// Keep the original command status even when confirmation fails. Retrying a
// successful toggle would undo it. Finish the read even if the caller disconnects.
pub(super) async fn refresh_after(
    state: &ApiState,
    identity: ClientIdentity,
    status: &CommandStatus,
    guard: OwnedMutexGuard<()>,
) -> Option<Box<GameSnapshot>> {
    if status.is_error() {
        return None;
    }
    let state = state.clone();
    let command_id = status.command_id;
    let pending = status.state == CommandState::Accepted;
    let completed = status.completed_tick_ms;
    let read = tokio::spawn(async move {
        let _guard = guard;
        let tick = if pending {
            let query = CommandOperation::Query {
                command_id,
                wait_ms: MAX_COMMAND_WAIT_MS,
            };
            let result = route(&state, identity.pid, identity, query).await.ok()?;
            if result.state != CommandState::Executed {
                return None;
            }
            result.completed_tick_ms?
        } else {
            completed?
        };
        refresh(&state, identity, tick)
            .await
            .inspect_err(|_| {
                tracing::warn!(
                    pid = identity.pid,
                    command_id,
                    "Could not confirm group setting after toggle"
                );
            })
            .ok()
    });
    if pending {
        return None;
    }
    read.await.ok().flatten()
}
