//! Player waits check the current view. Legend waits consume the client's ordered self-look updates.

use super::{ApiError, ClientSnapshot, Condition, Outcome, WorldObject};
use crate::commands::player;
use darpc_model::LegendUpdate;
use rmcp::schemars;
use serde::{Deserialize, Serialize};

const fn include_hidden() -> bool {
    true
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(inline)]
pub(super) struct PlayerFilter {
    /// Exact name of a player in view, ignoring ASCII case.
    #[schemars(length(min = 1, max = darpc_protocol::MAX_OBJECT_NAME_LEN))]
    name: String,
    /// Set false to require the client to report is_hidden=false.
    #[serde(default = "include_hidden")]
    include_hidden: bool,
}

#[derive(Serialize)]
pub(super) struct Player {
    object_id: u32,
    name: String,
    x: i32,
    y: i32,
    is_hidden: bool,
}

impl PlayerFilter {
    pub(super) fn valid(&self) -> bool {
        !self.name.trim().is_empty() && self.name.len() <= darpc_protocol::MAX_OBJECT_NAME_LEN
    }

    pub(super) fn check(
        &self,
        pid: u32,
        current: &ClientSnapshot,
        require_profile: bool,
    ) -> Result<Option<Outcome>, ApiError> {
        let Some(WorldObject::Player {
            id,
            name: Some(name),
            x,
            y,
            is_hidden,
            profile,
            ..
        }) = player::visible_player(pid, current, &self.name)?
        else {
            return Ok(None);
        };
        if !self.include_hidden && *is_hidden {
            return Ok(None);
        }
        let player = || Player {
            object_id: *id,
            name: name.clone(),
            x: *x,
            y: *y,
            is_hidden: *is_hidden,
        };
        if require_profile {
            return Ok(profile
                .as_ref()
                .map(|profile| Outcome::PlayerProfileAvailable {
                    player: player(),
                    inspected_tick_ms: profile.inspected_tick_ms,
                }));
        }
        Ok(Some(Outcome::PlayerInView { player: player() }))
    }
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(inline)]
pub(super) struct LegendFilter {
    /// Exact legend tag, ignoring ASCII case. Omit to match any tag.
    #[schemars(length(min = 1, max = darpc_protocol::MAX_LEGEND_TAG_LEN))]
    tag: Option<String>,
}

impl LegendFilter {
    pub(super) fn valid(&self) -> bool {
        self.tag.as_ref().is_none_or(|tag| {
            !tag.trim().is_empty() && tag.len() <= darpc_protocol::MAX_LEGEND_TAG_LEN
        })
    }

    fn matches(&self, tag: &str) -> bool {
        self.tag
            .as_ref()
            .is_none_or(|wanted| wanted.eq_ignore_ascii_case(tag))
    }
}

pub(super) fn legend_event(condition: &Condition, update: LegendUpdate) -> Option<Outcome> {
    match (condition, update) {
        (Condition::LegendMarkAdded(filter), LegendUpdate::MarkAdded { mark })
            if filter.matches(&mark.tag) =>
        {
            Some(Outcome::LegendMarkAdded { mark: mark.into() })
        }
        (Condition::LegendMarkChanged(filter), LegendUpdate::MarkChanged { previous, current })
            if filter.matches(&previous.tag) || filter.matches(&current.tag) =>
        {
            Some(Outcome::LegendMarkChanged {
                previous: previous.into(),
                current: current.into(),
            })
        }
        (Condition::LegendMarkRemoved(filter), LegendUpdate::MarkRemoved { mark })
            if filter.matches(&mark.tag) =>
        {
            Some(Outcome::LegendMarkRemoved { mark: mark.into() })
        }
        _ => None,
    }
}
