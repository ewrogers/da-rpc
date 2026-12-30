//! Accumulate positive counter changes before a committed batch is collapsed
//! into its final snapshot. Never infer a rollover amount from a decrease.
use crate::state::prior_character;
use darpc_model::{CharacterSnapshot, ClientSnapshot};
use std::sync::Arc;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct Gains {
    // A reconnect may reuse the same PID, DLL identity and world generation.
    epoch: Arc<()>,
    pub(crate) experience: u64,
    pub(crate) ability_points: u64,
    pub(crate) gold: u64,
    pub(crate) gaps: u64,
}

#[derive(Clone, Copy)]
pub(super) struct Counters(u32, Option<u32>, u32);

impl From<&CharacterSnapshot> for Counters {
    fn from(c: &CharacterSnapshot) -> Self {
        Self(
            c.progression.experience,
            c.progression.ability_points,
            c.gold,
        )
    }
}

impl Gains {
    pub(crate) fn same_epoch(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.epoch, &other.epoch)
    }

    pub(super) fn refresh(
        &mut self,
        old: Option<&ClientSnapshot>,
        new: &ClientSnapshot,
        recovering: bool,
    ) {
        let Some(before) = prior_character(old, new) else {
            *self = Self::default();
            return;
        };
        if recovering || old.is_some_and(|s| s.event_sequence != new.event_sequence) {
            self.gaps += 1;
        } else if let Some(after) = &new.character {
            self.update(before.into(), after);
        }
    }

    pub(super) fn update(&mut self, before: Counters, after: &CharacterSnapshot) {
        let Counters(xp, ap, gold) = after.into();
        self.experience += u64::from(xp.saturating_sub(before.0));
        if let Some((old, new)) = before.1.zip(ap) {
            self.ability_points += u64::from(new.saturating_sub(old));
        }
        self.gold += u64::from(gold.saturating_sub(before.2));
    }
}
