use super::{ClientSnapshot, Condition, Outcome};
use crate::registry::combat::{Combat, Detail, Event};
use darpc_model::StateEvent;

pub(super) fn event(condition: &Condition, update: &StateEvent, at: i64) -> Option<Outcome> {
    let e = Event::read(update, at)?;
    let matches = |id: Option<std::num::NonZeroU32>| id.is_none_or(|n| n.get() == e.object_id);
    match (condition, &e.detail) {
        (Condition::ObjectDamaged { object_id }, Detail::Damage { .. }) if matches(*object_id) => {
            Some(Outcome::ObjectDamaged(e))
        }
        (
            Condition::ObjectAnimation {
                object_id,
                animation,
            },
            Detail::Animation { animation: a, .. },
        ) if matches(*object_id) && animation.is_none_or(|n| n == *a) => {
            Some(Outcome::ObjectAnimation(e))
        }
        (
            Condition::ObjectEffect {
                object_id,
                effect,
                source_id,
            },
            Detail::Effect {
                effect: f,
                source_id: s,
                ..
            },
        ) if matches(*object_id)
            && effect.is_none_or(|n| n == *f)
            && source_id.is_none_or(|n| Some(n.get()) == *s) =>
        {
            Some(Outcome::ObjectEffect(e))
        }
        _ => None,
    }
}

pub(super) fn observed(
    condition: &Condition,
    game: &ClientSnapshot,
    data: &Combat,
) -> Option<Outcome> {
    let id = match condition {
        Condition::TargetAvailable(filter) => {
            return filter
                .matches(game, data)
                .min_by_key(|r| r.0)
                .map(|(_, target)| Outcome::TargetAvailable(target));
        }
        Condition::ObjectHealthAbove { object_id, .. }
        | Condition::ObjectHealthBelow { object_id, .. }
        | Condition::ObjectHealthFull { object_id } => object_id.get(),
        Condition::GroupMemberHealthBelow { threshold, name } => {
            let member = super::super::combat::members(game, data)?
                .into_iter()
                .find(|m| {
                    name.as_ref().is_none_or(|n| m.name.eq_ignore_ascii_case(n))
                        && m.health.is_some_and(|h| h.health_percent < *threshold)
                })?;
            return Some(Outcome::GroupMemberHealthBelow(member));
        }
        _ => return None,
    };
    let health = *data.health.get(&id)?;
    match condition {
        Condition::ObjectHealthAbove { threshold, .. } if health.health_percent > *threshold => {
            Some(Outcome::ObjectHealthAbove {
                object_id: id,
                health,
            })
        }
        Condition::ObjectHealthBelow { threshold, .. } if health.health_percent < *threshold => {
            Some(Outcome::ObjectHealthBelow {
                object_id: id,
                health,
            })
        }
        Condition::ObjectHealthFull { .. } if health.health_percent == 100 => {
            Some(Outcome::ObjectHealthFull {
                object_id: id,
                health,
            })
        }
        _ => None,
    }
}
