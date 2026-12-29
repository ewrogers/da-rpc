//! Browse native bulletins without adding mail or drafts to general observations.

use super::{ApiError, ApiState, CommandStatus, Detail, ToolResult, command, output};
use crate::{
    bulletin::{
        BulletinOperation, BulletinPagination, BulletinSectionKind, BulletinSnapshot,
        BulletinViewport,
    },
    commands::{self, bulletin},
    state::ObservationMetadata,
};
use axum::http::StatusCode;
use darpc_model::{BulletinCompose, BulletinSection, BulletinState, BulletinView};
use rmcp::schemars;
use serde::{Deserialize, Serialize};
use std::num::NonZeroU32;

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(extend("dependentRequired" = {"x":["y"],"y":["x"]}))]
pub(super) struct OpenBulletin {
    /// PID as a string or character name.
    client: String,
    /// World board column. Omit both coordinates to list server sections.
    #[schemars(range(min = 0, max = u16::MAX))]
    x: Option<u16>,
    /// World board row on the current map.
    #[schemars(range(min = 0, max = u16::MAX))]
    y: Option<u16>,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct GetBulletin {
    /// PID as a string or character name.
    client: String,
    /// Compact summarizes rows and omits bodies. Full includes an open article or mail body.
    #[serde(default)]
    detail: Detail,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[schemars(extend("unevaluatedProperties" = false))]
pub(super) struct NavigateBulletin {
    /// PID as a string or character name.
    pub(super) client: String,
    /// Current bulletin.revision from get_bulletin, distinct from observation.revision.
    pub(super) revision: NonZeroU32,
    #[serde(flatten)]
    pub(super) navigation: bulletin::Navigation,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct CloseBulletin {
    /// PID as a string or character name.
    pub(super) client: String,
    /// Current bulletin.revision from get_bulletin.
    pub(super) revision: NonZeroU32,
}

pub(super) async fn open(state: &ApiState, args: OpenBulletin) -> Result<CommandStatus, ApiError> {
    let tile = match (args.x, args.y) {
        (Some(x), Some(y)) => Some((x, y)),
        (None, None) => None,
        _ => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_destination",
                "Provide both x and y or neither",
                None,
            ));
        }
    };
    bulletin::open(state, &args.client, tile).await
}

pub(super) async fn read(state: &ApiState, args: GetBulletin) -> ToolResult {
    let (pid, _, snapshot) = match commands::recent_snapshot(state, &args.client).await {
        Ok(value) => value,
        Err(error) => return command(Err(error)),
    };
    let active = snapshot.active_bulletin.as_ref();
    // Even full entry reads must not reveal an unsent draft if the player opened a composer.
    if matches!(args.detail, Detail::Full)
        && !active.is_some_and(|s| matches!(s.view, BulletinView::Compose(_)))
    {
        return output(BulletinSnapshot::from_model(pid, &snapshot), false);
    }
    output(
        Summary {
            observation: ObservationMetadata::from_model(pid, &snapshot),
            bulletin: active.map(Compact::from),
        },
        false,
    )
}

#[derive(Serialize)]
struct Summary<'a> {
    observation: ObservationMetadata,
    bulletin: Option<Compact<'a>>,
}

#[derive(Serialize)]
struct Compact<'a> {
    revision: u32,
    pending: Option<BulletinOperation>,
    can_go_back: bool,
    can_go_forward: bool,
    view: View<'a>,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum View<'a> {
    Sections {
        heading: &'a str,
        sections: Vec<Section<'a>>,
        selected_section_id: Option<u16>,
        viewport: BulletinViewport,
        truncated: bool,
    },
    Entries {
        section: Section<'a>,
        entries: Vec<Entry<'a>>,
        selected_entry_id: Option<i16>,
        viewport: BulletinViewport,
        pagination: BulletinPagination,
        truncated: bool,
    },
    Entry {
        section: Section<'a>,
        entry: Entry<'a>,
        viewport: BulletinViewport,
    },
    BoardPost {
        section: Section<'a>,
    },
    PlayerMail {
        mailbox: Section<'a>,
    },
}

#[derive(Serialize)]
struct Section<'a> {
    id: u16,
    name: &'a str,
    kind: BulletinSectionKind,
}

impl<'a> From<&'a BulletinSection> for Section<'a> {
    fn from(section: &'a BulletinSection) -> Self {
        Self {
            id: section.id,
            name: &section.name,
            kind: section.kind.into(),
        }
    }
}

#[derive(Serialize)]
struct Entry<'a> {
    id: i16,
    author: &'a str,
    subject: &'a str,
}

impl<'a> From<&'a BulletinState> for Compact<'a> {
    fn from(state: &'a BulletinState) -> Self {
        let view = match &state.view {
            BulletinView::Sections {
                heading,
                sections,
                selected_section_id,
                viewport,
                truncated,
            } => View::Sections {
                heading,
                sections: sections.iter().map(Section::from).collect(),
                selected_section_id: *selected_section_id,
                viewport: (*viewport).into(),
                truncated: *truncated,
            },
            BulletinView::Entries {
                section,
                entries,
                selected_entry_id,
                viewport,
                pagination,
                truncated,
            } => View::Entries {
                section: section.into(),
                entries: entries
                    .iter()
                    .map(|e| Entry {
                        id: e.id,
                        author: &e.author,
                        subject: &e.subject,
                    })
                    .collect(),
                selected_entry_id: *selected_entry_id,
                viewport: (*viewport).into(),
                pagination: (*pagination).into(),
                truncated: *truncated,
            },
            BulletinView::Entry {
                section,
                entry,
                viewport,
            } => View::Entry {
                section: section.into(),
                entry: Entry {
                    id: entry.id,
                    author: &entry.author,
                    subject: &entry.subject,
                },
                viewport: (*viewport).into(),
            },
            BulletinView::Compose(BulletinCompose::BoardPost { section, .. }) => View::BoardPost {
                section: section.into(),
            },
            BulletinView::Compose(BulletinCompose::PlayerMail { mailbox, .. }) => {
                View::PlayerMail {
                    mailbox: mailbox.into(),
                }
            }
        };
        Self {
            revision: state.revision,
            pending: state.pending.map(Into::into),
            can_go_back: state.can_go_back,
            can_go_forward: state.can_go_forward,
            view,
        }
    }
}
