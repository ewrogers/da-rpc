//! Match a ready dialog by its current speaker and interaction.

use crate::commands::dialog::ObjectTarget;
use darpc_model::{DialogInteraction, DialogState};
use rmcp::schemars;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Deserialize, Eq, PartialEq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(inline)]
pub(super) enum Interaction {
    Message,
    Choices,
    Input,
    Items,
    Inventory,
    Spells,
    Skills,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(inline)]
pub(super) struct Filter {
    /// NPC object ID or exact speaker name, ignoring ASCII case.
    npc: Option<ObjectTarget>,
    /// Required interaction type from get_dialog.
    interaction: Option<Interaction>,
}

#[derive(Serialize)]
pub(super) struct Ready {
    dialog_revision: u32,
    npc_id: u32,
    npc: Option<String>,
    interaction: Interaction,
}

impl Filter {
    pub(super) fn valid(&self) -> bool {
        match &self.npc {
            Some(ObjectTarget::Name(name)) => !name.trim().is_empty() && name.len() <= 255,
            Some(ObjectTarget::Id(id)) => *id != 0,
            None => true,
        }
    }

    pub(super) fn ready(&self, page: &DialogState) -> Option<Ready> {
        if page.response_pending {
            return None;
        }
        let interaction = match page.interaction {
            DialogInteraction::Message => Interaction::Message,
            DialogInteraction::Choices(_) => Interaction::Choices,
            DialogInteraction::Input(_) => Interaction::Input,
            DialogInteraction::Items(_) => Interaction::Items,
            DialogInteraction::Inventory(_) => Interaction::Inventory,
            DialogInteraction::Spells(_) => Interaction::Spells,
            DialogInteraction::Skills(_) => Interaction::Skills,
            DialogInteraction::Unsupported | DialogInteraction::Protected => return None,
        };
        if self.interaction.is_some_and(|wanted| interaction != wanted) {
            return None;
        }
        match &self.npc {
            Some(ObjectTarget::Id(id)) if *id != page.target.id => return None,
            Some(ObjectTarget::Name(name))
                if !page.speaker.name.as_deref()?.eq_ignore_ascii_case(name) =>
            {
                return None;
            }
            _ => {}
        }
        Some(Ready {
            dialog_revision: page.revision,
            npc_id: page.target.id,
            npc: page.speaker.name.clone(),
            interaction,
        })
    }
}
