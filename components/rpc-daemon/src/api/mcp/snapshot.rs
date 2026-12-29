//! Project a single retained observation without requesting a client refresh.

use super::{ApiError, ApiState, GameStatus};
use crate::{
    api::resolve_client,
    dialog::DialogState,
    field_map::FieldMapState,
    message_dialog::MessageDialogsState,
    registry::{ClientIdentity, ClientSnapshot, ClientSnapshotStatus, hex},
    state::{Effect, WorldObject},
};
use axum::http::StatusCode;
use darpc_model::ClientSnapshot as GameSnapshot;
use serde::Serialize;
use std::sync::Arc;

#[derive(Serialize)]
pub(super) struct Snapshot {
    instance_id: String,
    #[serde(flatten)]
    status: GameStatus,
    effects: Option<Vec<Effect>>,
    objects: Option<Vec<WorldObject>>,
    dialog: Option<DialogState>,
    message_dialogs: MessageDialogsState,
    field_map: Option<FieldMapState>,
    bulletin_open: bool,
}

pub(super) fn connected(client: &ClientSnapshot) -> Result<ClientIdentity, ApiError> {
    client
        .identity
        .filter(|_| client.status == ClientSnapshotStatus::Connected)
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "client_disconnected",
                "The selected client is not connected",
                Some(client.pid),
            )
        })
}

pub(super) fn current(client: &ClientSnapshot) -> Result<&Arc<GameSnapshot>, ApiError> {
    client
        .game_snapshot
        .as_ref()
        .filter(|_| client.snapshot_reason.is_none())
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "observation_unavailable",
                client
                    .snapshot_reason
                    .as_deref()
                    .unwrap_or("No current client observation"),
                Some(client.pid),
            )
        })
}

pub(super) fn read(state: &ApiState, selector: &str) -> Result<Snapshot, ApiError> {
    let registry = state.snapshot();
    let client = resolve_client(&registry, selector)?;
    let identity = connected(client)?;
    let snapshot = current(client)?;
    Ok(Snapshot {
        instance_id: hex(&identity.dll_instance_id),
        status: GameStatus::from_model(client.pid, snapshot),
        effects: snapshot
            .character
            .as_ref()
            .and_then(|c| c.effects.as_ref())
            .map(|effects| effects.iter().copied().map(Effect::from).collect()),
        objects: snapshot
            .objects
            .as_ref()
            .map(|objects| objects.iter().map(WorldObject::from).collect()),
        dialog: snapshot.dialog.as_ref().map(DialogState::from),
        message_dialogs: MessageDialogsState::from(&snapshot.message_dialogs),
        field_map: snapshot.active_field_map.as_ref().map(FieldMapState::from),
        // The bulletin can contain player mail and unsent drafts.
        bulletin_open: snapshot.active_bulletin.is_some(),
    })
}
