use super::*;
use darpc_model::{BulletinPagination, BulletinState, BulletinView};
use darpc_protocol::{
    BulletinAction, BulletinBody, BulletinCommand, BulletinComposeKind, BulletinNavigation,
    BulletinOpen, BulletinRecipient, BulletinSubject,
};
use rmcp::schemars;

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct BulletinActionRequest {
    /// Use zero for open requests; otherwise use the current bulletin revision.
    revision: u32,
    action: BulletinActionOptions,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum BulletinActionOptions {
    OpenServerList,
    OpenWorldBoard {
        x: u16,
        y: u16,
    },
    OpenSection {
        section_id: u16,
    },
    SelectSection {
        section_id: u16,
    },
    OpenEntry {
        entry_id: i16,
    },
    SelectEntry {
        entry_id: i16,
    },
    LoadOlder,
    Scroll {
        position: i32,
    },
    Back,
    Forward,
    PreviousEntry,
    NextEntry,
    BeginBoardPost,
    BeginPlayerMail,
    BeginReply,
    UpdateBoardPost {
        subject: String,
        body: String,
    },
    UpdatePlayerMail {
        recipient: String,
        subject: String,
        body: String,
    },
    SubmitCompose,
    DeleteEntry {
        entry_id: i16,
    },
    HighlightEntry {
        entry_id: i16,
    },
    Close,
}

/// Performs one revision-guarded action against the native bulletin session.
#[utoipa::path(
    post,
    path = "/clients/{client}/bulletin/actions",
    params(("client" = String, Path)),
    request_body = BulletinActionRequest,
    responses(
        (status = 200, body = CommandStatus),
        (status = 202, body = CommandStatus),
        (status = 400, body = crate::api::ErrorState),
        (status = 409, body = crate::api::ErrorState),
        (status = 429, body = crate::api::ErrorState),
        (status = 503, body = crate::api::ErrorState),
        (status = 504, body = crate::api::ErrorState)
    )
)]
pub(crate) async fn action(
    State(state): State<ApiState>,
    Path(identifier): Path<String>,
    request: Result<Json<BulletinActionRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<CommandStatus>), ApiError> {
    let Json(request) = action_request(request)?;
    let (pid, identity, snapshot) = session(&state, &identifier).await?;
    if matches!(
        request.action,
        BulletinActionOptions::OpenServerList | BulletinActionOptions::OpenWorldBoard { .. }
    ) {
        if request.revision != 0 {
            return Err(bad_request(
                pid,
                "invalid_bulletin_revision",
                "bulletin open requests require revision zero",
            ));
        }
    } else {
        reviewed(pid, &snapshot, request.revision)?;
    }
    let action = protocol_action(pid, request.action)?;
    submit(&state, pid, identity, request.revision, action)
        .await
        .map(action_response)
}

async fn session(
    state: &ApiState,
    identifier: &str,
) -> Result<(u32, ClientIdentity, Box<GameSnapshot>), ApiError> {
    let (pid, identity, snapshot) = super::fresh_snapshot(state, identifier).await?;
    if snapshot.lifecycle != ClientLifecycle::InGame {
        return Err(conflict(
            pid,
            "client_not_in_game",
            "the client is not currently in game",
        ));
    }
    Ok((pid, identity, snapshot))
}

fn reviewed(pid: u32, snapshot: &GameSnapshot, revision: u32) -> Result<&BulletinState, ApiError> {
    let bulletin = snapshot.active_bulletin.as_ref().ok_or_else(|| {
        conflict(
            pid,
            "bulletin_unavailable",
            "no native bulletin session is active",
        )
    })?;
    if bulletin.revision != revision {
        return Err(conflict(
            pid,
            "stale_bulletin",
            "the bulletin state changed after the supplied revision",
        ));
    }
    Ok(bulletin)
}

async fn submit(
    state: &ApiState,
    pid: u32,
    identity: ClientIdentity,
    revision: u32,
    action: BulletinAction,
) -> Result<CommandStatus, ApiError> {
    execute_action(
        state,
        pid,
        identity,
        ProtocolKind::Bulletin(BulletinCommand { revision, action }),
    )
    .await
}

pub(crate) async fn open(
    state: &ApiState,
    identifier: &str,
    tile: Option<(u16, u16)>,
) -> Result<CommandStatus, ApiError> {
    let (pid, identity, snapshot) = session(state, identifier).await?;
    if snapshot.active_bulletin.is_some() {
        return Err(conflict(
            pid,
            "bulletin_already_open",
            "Read the open bulletin before navigating or closing it",
        ));
    }
    let open = match tile {
        Some((x, y)) => {
            movement::validate_destination(
                pid,
                &snapshot,
                Destination {
                    x: x.into(),
                    y: y.into(),
                },
            )?;
            BulletinOpen::WorldTile { x, y }
        }
        None => BulletinOpen::ServerList,
    };
    submit(state, pid, identity, 0, BulletinAction::Open(open)).await
}

pub(crate) async fn close(
    state: &ApiState,
    identifier: &str,
    revision: NonZeroU32,
) -> Result<CommandStatus, ApiError> {
    let (pid, identity, snapshot) = session(state, identifier).await?;
    reviewed(pid, &snapshot, revision.get())?;
    submit(state, pid, identity, revision.get(), BulletinAction::Close).await
}

/// Navigation deliberately excludes composition, submission and moderation.
#[derive(Deserialize, schemars::JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(inline)]
pub(crate) enum Navigation {
    OpenSection {
        #[schemars(range(min = 0, max = u16::MAX))]
        section_id: u16,
    },
    SelectSection {
        #[schemars(range(min = 0, max = u16::MAX))]
        section_id: u16,
    },
    OpenEntry {
        #[schemars(range(min = i16::MIN, max = i16::MAX))]
        entry_id: i16,
    },
    SelectEntry {
        #[schemars(range(min = i16::MIN, max = i16::MAX))]
        entry_id: i16,
    },
    LoadOlder {},
    Scroll {
        #[schemars(range(min = 0))]
        position: i32,
    },
    Back {},
    Forward {},
    PreviousEntry {},
    NextEntry {},
}

pub(crate) async fn navigate(
    state: &ApiState,
    identifier: &str,
    revision: NonZeroU32,
    navigation: Navigation,
) -> Result<CommandStatus, ApiError> {
    let (pid, identity, snapshot) = session(state, identifier).await?;
    let bulletin = reviewed(pid, &snapshot, revision.get())?;
    if bulletin.pending.is_some() {
        return Err(conflict(
            pid,
            "bulletin_pending",
            "Wait for the current bulletin request to finish",
        ));
    }
    use BulletinView::{Entries, Entry, Sections};
    use Navigation::*;
    let action = match (navigation, &bulletin.view) {
        (OpenSection { section_id }, Sections { sections, .. })
            if sections.iter().any(|s| s.id == section_id) =>
        {
            BulletinAction::OpenSection { section_id }
        }
        (SelectSection { section_id }, Sections { sections, .. })
            if sections.iter().any(|s| s.id == section_id) =>
        {
            BulletinAction::SelectSection { section_id }
        }
        (OpenEntry { entry_id }, Entries { entries, .. })
            if entries.iter().any(|e| e.id == entry_id) =>
        {
            BulletinAction::OpenEntry { entry_id }
        }
        (SelectEntry { entry_id }, Entries { entries, .. })
            if entries.iter().any(|e| e.id == entry_id) =>
        {
            BulletinAction::SelectEntry { entry_id }
        }
        (
            LoadOlder {},
            Entries {
                entries,
                pagination: BulletinPagination::Ready,
                ..
            },
        ) if entries
            .iter()
            .map(|e| e.id)
            .min()
            .is_some_and(|oldest| oldest > 1) =>
        {
            BulletinAction::LoadOlder
        }
        (
            Scroll { position },
            Sections { viewport, .. } | Entries { viewport, .. } | Entry { viewport, .. },
        ) if (0..=viewport.maximum).contains(&position) => BulletinAction::Scroll { position },
        (Back {}, _) if bulletin.can_go_back => BulletinAction::Navigate(BulletinNavigation::Back),
        (Forward {}, _) if bulletin.can_go_forward => {
            BulletinAction::Navigate(BulletinNavigation::Forward)
        }
        (PreviousEntry {}, Entry { .. }) => {
            BulletinAction::Navigate(BulletinNavigation::PreviousEntry)
        }
        (NextEntry {}, Entry { .. }) => BulletinAction::Navigate(BulletinNavigation::NextEntry),
        _ => {
            return Err(conflict(
                pid,
                "invalid_bulletin_action",
                "That action or target is unavailable in the current bulletin view",
            ));
        }
    };
    submit(state, pid, identity, revision.get(), action).await
}

fn protocol_action(pid: u32, action: BulletinActionOptions) -> Result<BulletinAction, ApiError> {
    Ok(match action {
        BulletinActionOptions::OpenServerList => BulletinAction::Open(BulletinOpen::ServerList),
        BulletinActionOptions::OpenWorldBoard { x, y } => {
            BulletinAction::Open(BulletinOpen::WorldTile { x, y })
        }
        BulletinActionOptions::OpenSection { section_id } => {
            BulletinAction::OpenSection { section_id }
        }
        BulletinActionOptions::SelectSection { section_id } => {
            BulletinAction::SelectSection { section_id }
        }
        BulletinActionOptions::OpenEntry { entry_id } => BulletinAction::OpenEntry { entry_id },
        BulletinActionOptions::SelectEntry { entry_id } => BulletinAction::SelectEntry { entry_id },
        BulletinActionOptions::LoadOlder => BulletinAction::LoadOlder,
        BulletinActionOptions::Scroll { position } => BulletinAction::Scroll { position },
        BulletinActionOptions::Back => BulletinAction::Navigate(BulletinNavigation::Back),
        BulletinActionOptions::Forward => BulletinAction::Navigate(BulletinNavigation::Forward),
        BulletinActionOptions::PreviousEntry => {
            BulletinAction::Navigate(BulletinNavigation::PreviousEntry)
        }
        BulletinActionOptions::NextEntry => BulletinAction::Navigate(BulletinNavigation::NextEntry),
        BulletinActionOptions::BeginBoardPost => {
            BulletinAction::BeginCompose(BulletinComposeKind::BoardPost)
        }
        BulletinActionOptions::BeginPlayerMail => {
            BulletinAction::BeginCompose(BulletinComposeKind::PlayerMail)
        }
        BulletinActionOptions::BeginReply => {
            BulletinAction::BeginCompose(BulletinComposeKind::Reply)
        }
        BulletinActionOptions::UpdateBoardPost { subject, body } => {
            BulletinAction::UpdateBoardPost {
                subject: subject_value(pid, &subject)?,
                body: body_value(pid, &body)?,
            }
        }
        BulletinActionOptions::UpdatePlayerMail {
            recipient,
            subject,
            body,
        } => BulletinAction::UpdatePlayerMail {
            recipient: BulletinRecipient::new(&recipient).ok_or_else(|| {
                bad_request(
                    pid,
                    "invalid_bulletin_recipient",
                    "recipient must be ASCII, NUL-free, and at most 15 bytes",
                )
            })?,
            subject: subject_value(pid, &subject)?,
            body: body_value(pid, &body)?,
        },
        BulletinActionOptions::SubmitCompose => BulletinAction::SubmitCompose,
        BulletinActionOptions::DeleteEntry { entry_id } => BulletinAction::DeleteEntry { entry_id },
        BulletinActionOptions::HighlightEntry { entry_id } => {
            BulletinAction::HighlightEntry { entry_id }
        }
        BulletinActionOptions::Close => BulletinAction::Close,
    })
}

fn subject_value(pid: u32, value: &str) -> Result<BulletinSubject, ApiError> {
    BulletinSubject::new(value).ok_or_else(|| {
        bad_request(
            pid,
            "invalid_bulletin_subject",
            "subject must be ASCII, NUL-free, and at most 60 bytes",
        )
    })
}

fn body_value(pid: u32, value: &str) -> Result<BulletinBody, ApiError> {
    BulletinBody::new(value).ok_or_else(|| {
        bad_request(
            pid,
            "invalid_bulletin_body",
            "body must be ASCII, NUL-free, and at most 3000 bytes",
        )
    })
}

fn bad_request(pid: u32, code: &'static str, message: &str) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, code, message, Some(pid))
}

fn conflict(pid: u32, code: &'static str, message: &str) -> ApiError {
    ApiError::new(StatusCode::CONFLICT, code, message, Some(pid))
}
