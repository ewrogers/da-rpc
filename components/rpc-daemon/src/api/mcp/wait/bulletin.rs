//! Wait results identify a page without exposing subjects, mail or draft text.

use super::{Condition, Outcome};
use darpc_model::{BulletinCompose, BulletinState, BulletinUpdate, BulletinView};
use rmcp::schemars;
use serde::{Deserialize, Serialize};
use std::num::NonZeroU32;

#[derive(Clone, Copy, Deserialize, PartialEq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(inline)]
enum View {
    Sections,
    Entries,
    Entry,
    BoardPost,
    PlayerMail,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(inline)]
pub(super) struct Filter {
    /// Previous bulletin.revision. Omit to wait for the next change.
    pub(super) revision: Option<NonZeroU32>,
    /// Require this view after the change.
    view: Option<View>,
    /// Match the open section, including a mailbox whose ID is zero.
    #[schemars(range(min = 0, max = u16::MAX))]
    section_id: Option<u16>,
    /// Match an opened entry, not a selected list row.
    #[schemars(range(min = i16::MIN, max = i16::MAX))]
    entry_id: Option<i16>,
}

impl Filter {
    pub(super) fn valid(&self) -> bool {
        !(self.section_id.is_some() && self.view == Some(View::Sections)
            || self.entry_id.is_some() && self.view.is_some_and(|v| v != View::Entry))
    }

    fn changed(&self, state: &BulletinState) -> Option<Outcome> {
        // A submitted navigation request advances the revision before its reply.
        if state.pending.is_some() || self.revision.is_some_and(|r| r.get() == state.revision) {
            return None;
        }
        let page = Page::from(state);
        (self.view.is_none_or(|v| v == page.view)
            && self.section_id.is_none_or(|id| Some(id) == page.section_id)
            && self.entry_id.is_none_or(|id| Some(id) == page.entry_id))
        .then_some(Outcome::BulletinChanged(page))
    }
}

#[derive(Serialize)]
pub(super) struct Page {
    bulletin_revision: u32,
    view: View,
    section_id: Option<u16>,
    entry_id: Option<i16>,
}

impl From<&BulletinState> for Page {
    fn from(state: &BulletinState) -> Self {
        let (view, section_id, entry_id) = match &state.view {
            BulletinView::Sections { .. } => (View::Sections, None, None),
            BulletinView::Entries { section, .. } => (View::Entries, Some(section.id), None),
            BulletinView::Entry { section, entry, .. } => {
                (View::Entry, Some(section.id), Some(entry.id))
            }
            BulletinView::Compose(BulletinCompose::BoardPost { section, .. }) => {
                (View::BoardPost, Some(section.id), None)
            }
            BulletinView::Compose(BulletinCompose::PlayerMail { mailbox, .. }) => {
                (View::PlayerMail, Some(mailbox.id), None)
            }
        };
        Self {
            bulletin_revision: state.revision,
            view,
            section_id,
            entry_id,
        }
    }
}

pub(super) fn snapshot(
    condition: &Condition,
    previous: Option<&BulletinState>,
    current: Option<&BulletinState>,
) -> Option<Outcome> {
    match condition {
        Condition::BulletinOpened {} => Some(Outcome::BulletinOpened(current?.into())),
        Condition::BulletinClosed {} if current.is_none() => Some(Outcome::BulletinClosed),
        Condition::BulletinChanged(filter) => {
            let state = current?;
            if filter.revision.is_none() && previous?.revision == state.revision {
                return None;
            }
            filter.changed(state)
        }
        _ => None,
    }
}

pub(super) fn event(condition: &Condition, update: &BulletinUpdate) -> Option<Outcome> {
    match (condition, update) {
        (Condition::BulletinOpened {}, BulletinUpdate::Opened(state)) => {
            Some(Outcome::BulletinOpened(state.into()))
        }
        (
            Condition::BulletinChanged(filter),
            BulletinUpdate::Changed(state) | BulletinUpdate::OperationResult { state, .. },
        ) => filter.changed(state),
        (Condition::BulletinClosed {}, BulletinUpdate::Closed { .. }) => {
            Some(Outcome::BulletinClosed)
        }
        _ => None,
    }
}
