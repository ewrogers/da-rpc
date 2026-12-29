//! Resolve both endpoints against one panel. MCP also checks that neither occupant
//! changed while the daemon obtained a fresh snapshot.

use super::*;
use darpc_model::CharacterSnapshot;
use rmcp::schemars;

#[derive(Clone, Copy, Default, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(inline)]
pub(crate) enum Panel {
    #[default]
    Inventory,
    Skills,
    Spells,
}

#[derive(Clone, Copy)]
pub(crate) enum View<'a> {
    Inventory(&'a [InventoryItem]),
    Skills(&'a [Skill]),
    Spells(&'a [Spell]),
}

// Deliberately exclude cooldowns, training progress and durability wear.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) struct Contents<'a> {
    pub(crate) name: Option<&'a str>,
    pub(crate) details: Details,
}

#[derive(Clone, Copy, Eq, PartialEq, Serialize)]
#[serde(untagged)]
pub(crate) enum Details {
    Item {
        quantity: u32,
        sprite: u16,
        dye_color: u8,
    },
    Ability {
        icon: u16,
    },
}

impl Panel {
    pub(crate) fn capacity(self) -> u8 {
        match self {
            Self::Inventory => MAX_ITEM_SLOT,
            Self::Skills => MAX_SKILL_SLOT,
            Self::Spells => MAX_SPELL_SLOT,
        }
    }

    pub(crate) fn view(self, character: &CharacterSnapshot) -> Option<View<'_>> {
        match self {
            Self::Inventory => character.inventory.as_deref().map(View::Inventory),
            Self::Skills => character.skillbook.as_deref().map(View::Skills),
            Self::Spells => character.spellbook.as_deref().map(View::Spells),
        }
    }

    pub(crate) fn require(self, pid: u32, snapshot: &GameSnapshot) -> Result<View<'_>, ApiError> {
        snapshot
            .character
            .as_ref()
            .and_then(|c| self.view(c))
            .ok_or_else(|| {
                let (code, message) = match self {
                    Self::Inventory => ("client_state_unavailable", "inventory is unavailable"),
                    Self::Skills => ("skillbook_unavailable", "skillbook is unavailable"),
                    Self::Spells => ("spellbook_unavailable", "spellbook is unavailable"),
                };
                ApiError::new(StatusCode::CONFLICT, code, message, Some(pid))
            })
    }

    pub(super) fn resolve(
        self,
        pid: u32,
        snapshot: &GameSnapshot,
        request: &SwapSlotsOptions,
    ) -> Result<SlotSwap, ApiError> {
        let view = self.require(pid, snapshot)?;
        let (source, destination) = view.resolve(pid, request)?;
        view.command(pid, source, destination)
    }
}

impl<'a> View<'a> {
    pub(crate) fn entries(mut self) -> impl Iterator<Item = (u8, Contents<'a>)> {
        std::iter::from_fn(move || {
            let (slot, name, details) = match &mut self {
                Self::Inventory(items) => {
                    let item = items.split_off_first()?;
                    (
                        item.slot,
                        item.name.as_deref(),
                        Details::Item {
                            quantity: item.quantity,
                            sprite: item.sprite,
                            dye_color: item.dye_color,
                        },
                    )
                }
                Self::Skills(skills) => {
                    let skill = skills.split_off_first()?;
                    (
                        skill.slot,
                        skill.name.as_deref(),
                        Details::Ability { icon: skill.icon },
                    )
                }
                Self::Spells(spells) => {
                    let spell = spells.split_off_first()?;
                    (
                        spell.slot,
                        spell.name.as_deref(),
                        Details::Ability { icon: spell.icon },
                    )
                }
            };
            Some((slot, Contents { name, details }))
        })
    }

    pub(crate) fn at(self, slot: u8) -> Option<Contents<'a>> {
        self.entries()
            .find_map(|(n, entry)| (n == slot).then_some(entry))
    }

    fn resolve(self, pid: u32, request: &SwapSlotsOptions) -> Result<(u8, u8), ApiError> {
        match self {
            Self::Inventory(items) => {
                resolve_slot_swap(pid, items, request, "inventory", MAX_ITEM_SLOT)
            }
            Self::Skills(skills) => {
                resolve_slot_swap(pid, skills, request, "skill", MAX_SKILL_SLOT)
            }
            Self::Spells(spells) => {
                resolve_slot_swap(pid, spells, request, "spell", MAX_SPELL_SLOT)
            }
        }
    }

    fn command(self, pid: u32, source: u8, destination: u8) -> Result<SlotSwap, ApiError> {
        let invalid = || selector_bad_request(pid, "selected entry has an invalid slot");
        Ok(match self {
            Self::Inventory(_) => SlotSwap::Inventory {
                source: interaction::item_slot(pid, source)?,
                destination: interaction::item_slot(pid, destination)?,
            },
            Self::Skills(_) => SlotSwap::Skillbook {
                source: SkillSlot::new(source).ok_or_else(invalid)?,
                destination: SkillSlot::new(destination).ok_or_else(invalid)?,
            },
            Self::Spells(_) => SlotSwap::Spellbook {
                source: SpellSlot::new(source).ok_or_else(invalid)?,
                destination: SpellSlot::new(destination).ok_or_else(invalid)?,
            },
        })
    }
}

fn owner(snapshot: &GameSnapshot) -> Option<(u32, &str)> {
    let character = snapshot.character.as_ref()?;
    character
        .id
        .zip(character.name.as_deref())
        .filter(|(id, name)| *id != 0 && !name.trim().is_empty())
}

pub(crate) async fn checked_swap(
    state: &ApiState,
    client: &str,
    panel: Panel,
    request: &SwapSlotsOptions,
) -> Result<CommandStatus, ApiError> {
    let (pid, identity, initial) = action_client(state, client)?;
    let character = owner(&initial).ok_or_else(|| {
        ApiError::new(
            StatusCode::CONFLICT,
            "client_state_unavailable",
            "Character identity is unavailable",
            Some(pid),
        )
    })?;
    let before = panel.require(pid, &initial)?;
    let (source, destination) = before.resolve(pid, request)?;
    let current = snapshot_for(state, identity, SnapshotFreshness::Fresh).await?;
    let after = panel.require(pid, &current)?;
    if current.lifecycle != ClientLifecycle::InGame
        || current.world_generation != initial.world_generation
        || owner(&current) != Some(character)
        || before.at(source) != after.at(source)
        || before.at(destination) != after.at(destination)
        || after.resolve(pid, request)? != (source, destination)
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "stale_slots",
            "Character or slots changed before the swap. Read the layout again",
            Some(pid),
        ));
    }
    let swap = after.command(pid, source, destination)?;
    execute_action(state, pid, identity, ProtocolKind::SwapSlots(swap)).await
}
