use super::{CommandState, CommandStatus, action_client, action_response, execute_action, route};
use crate::api::{ApiError, ApiState};
use crate::registry::ClientIdentity;
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use darpc_protocol::CommandKind as ProtocolKind;
use darpc_protocol::CommandOperation;

#[utoipa::path(
    post,
    path = "/clients/{client}/assail",
    summary = "Perform a basic attack",
    description = "Submits the native 0x13 client attack packet on the game thread.",
    params(("client" = String, Path)),
    responses(
        (status = 200, body = super::CommandStatus),
        (status = 202, body = super::CommandStatus),
        (status = 400, body = crate::api::ErrorState),
        (status = 409, body = crate::api::ErrorState),
        (status = 429, body = crate::api::ErrorState),
        (status = 503, body = crate::api::ErrorState),
        (status = 504, body = crate::api::ErrorState)
    )
)]
pub(crate) async fn assail(
    State(state): State<ApiState>,
    Path(identifier): Path<String>,
) -> Result<(StatusCode, Json<super::CommandStatus>), ApiError> {
    let (_, identity, _) = action_client(&state, &identifier)?;
    submit(&state, identity).await.map(action_response)
}

pub(crate) async fn submit(
    state: &ApiState,
    identity: ClientIdentity,
) -> Result<CommandStatus, ApiError> {
    let status = execute_action(state, identity.pid, identity, ProtocolKind::Assail).await?;
    if !status.is_error() {
        let _ = state.attacks.send((
            identity,
            status.command_id,
            status.state == CommandState::Executed,
        ));
    }
    Ok(status)
}

pub(crate) async fn confirm(
    state: &ApiState,
    identity: ClientIdentity,
    command_id: u32,
) -> Result<(), ApiError> {
    loop {
        let status = route(
            state,
            identity.pid,
            identity,
            CommandOperation::Query {
                command_id,
                wait_ms: 0,
            },
        )
        .await?;
        if status.kind != super::CommandKind::Assail || status.is_error() {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "attack_not_submitted",
                "Expected a successful Assail command",
                Some(identity.pid),
            ));
        }
        if status.state == CommandState::Executed {
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}
