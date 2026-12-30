//! Bounded, per-connection observations. A damage meter reports remaining
//! health, not damage dealt, and is only meaningful for one visible actor.
use crate::state::{WorldObjectKind, prior_character};
use darpc_model::{
    ClientSnapshot, EntityUpdate, ObjectUpdate, StateEvent, StateUpdate, WorldObject,
};
use rmcp::schemars;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Arc,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct Health {
    pub(crate) health_percent: u8,
    pub(crate) observed_at_unix_ms: i64,
    pub(crate) tick_ms: u32,
    pub(crate) event_sequence: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(inline)]
pub(crate) enum Kind {
    Damage,
    Animation,
    Effect,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct Event {
    pub(crate) object_id: u32,
    pub(crate) object_type: WorldObjectKind,
    name: Option<String>,
    x: i32,
    y: i32,
    pub(crate) event_sequence: u32,
    tick_ms: u32,
    observed_at_unix_ms: i64,
    #[serde(flatten)]
    pub(crate) detail: Detail,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum Detail {
    Damage {
        health_percent: u8,
    },
    Animation {
        animation: u8,
        initial_duration_ms: i32,
    },
    Effect {
        effect: u16,
        source_id: Option<u32>,
        frame_interval_ms: Option<i16>,
    },
}

impl Event {
    pub(crate) fn kind(&self) -> Kind {
        match self.detail {
            Detail::Damage { .. } => Kind::Damage,
            Detail::Animation { .. } => Kind::Animation,
            Detail::Effect { .. } => Kind::Effect,
        }
    }
    pub(crate) fn read(event: &StateEvent, observed_at_unix_ms: i64) -> Option<Self> {
        let StateUpdate::Entity(update) = &event.update else {
            return None;
        };
        let (entity, detail) = match update {
            EntityUpdate::Damaged {
                entity,
                health_percent,
            } if *health_percent <= 100 => (
                entity,
                Detail::Damage {
                    health_percent: *health_percent,
                },
            ),
            EntityUpdate::Animated {
                entity,
                animation,
                duration_10ms,
            } => (
                entity,
                Detail::Animation {
                    animation: *animation,
                    initial_duration_ms: i32::from((*duration_10ms as i16).wrapping_mul(10)),
                },
            ),
            EntityUpdate::Effect {
                entity,
                effect,
                source,
                frame_interval_ms,
            } => (
                entity,
                Detail::Effect {
                    effect: *effect,
                    source_id: source.as_ref().map(WorldObject::id),
                    frame_interval_ms: *frame_interval_ms,
                },
            ),
            _ => return None,
        };
        let name = match entity {
            WorldObject::Player { name, .. } | WorldObject::Creature { name, .. } => name.clone(),
            WorldObject::Item { .. } => return None,
        };
        let (x, y) = entity.position();
        Some(Self {
            object_id: entity.id(),
            object_type: entity.into(),
            name,
            x,
            y,
            event_sequence: event.sequence,
            tick_ms: event.tick_ms,
            observed_at_unix_ms,
            detail,
        })
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct Combat {
    pub(crate) events: VecDeque<Arc<Event>>,
    pub(crate) health: BTreeMap<u32, Health>,
}

fn same_actor(a: &WorldObject, b: &WorldObject) -> bool {
    a.id() == b.id()
        && match (a, b) {
            (WorldObject::Player { name: x, .. }, WorldObject::Player { name: y, .. }) => x == y,
            (
                WorldObject::Creature {
                    kind: k,
                    name: x,
                    sprite: s,
                    ..
                },
                WorldObject::Creature {
                    kind: l,
                    name: y,
                    sprite: t,
                    ..
                },
            ) => k == l && x == y && s == t,
            _ => false,
        }
}

impl Combat {
    pub(super) fn refresh(
        cache: &mut Arc<Self>,
        old: Option<&ClientSnapshot>,
        new: &ClientSnapshot,
    ) {
        let map = |s: &ClientSnapshot| s.character.as_ref()?.location.as_ref().map(|m| m.id);
        let Some(old) =
            old.filter(|s| prior_character(Some(s), new).is_some() && map(s) == map(new))
        else {
            *cache = Arc::default();
            return;
        };
        if cache.health.is_empty() {
            return;
        }
        // A replacement can hide a disappearance followed by reuse of the same ID.
        if old.event_sequence != new.event_sequence {
            Arc::make_mut(cache).health.clear();
            return;
        }
        if old.objects == new.objects {
            return;
        }
        let before = old.objects.as_deref().unwrap_or_default();
        let after = new.objects.as_deref().unwrap_or_default();
        Arc::make_mut(cache).health.retain(|id, _| {
            before
                .iter()
                .find(|o| o.id() == *id)
                .is_some_and(|a| after.iter().any(|b| same_actor(a, b)))
        });
    }

    pub(super) fn observe(
        cache: &mut Arc<Self>,
        s: &ClientSnapshot,
        event: &StateEvent,
        replaced: &[WorldObject],
    ) {
        match &event.update {
            StateUpdate::Location(l) if l.map.is_some() => *cache = Arc::default(),
            StateUpdate::Lifecycle(_) => *cache = Arc::default(),
            StateUpdate::Object(ObjectUpdate::Appeared(o) | ObjectUpdate::Disappeared(o))
                if !cache.health.is_empty() =>
            {
                let health = &mut Arc::make_mut(cache).health;
                health.remove(&o.id());
                for prior in replaced {
                    health.remove(&prior.id());
                }
            }
            StateUpdate::Entity(update) => {
                let now = chrono::Utc::now().timestamp_millis();
                let Some(entry) = Event::read(event, now) else {
                    return;
                };
                let data = Arc::make_mut(cache);
                if let EntityUpdate::Damaged {
                    entity,
                    health_percent,
                } = update
                    && s.objects
                        .as_deref()
                        .is_some_and(|objects| objects.iter().any(|o| same_actor(o, entity)))
                {
                    data.health.insert(
                        entity.id(),
                        Health {
                            health_percent: *health_percent,
                            observed_at_unix_ms: now,
                            tick_ms: event.tick_ms,
                            event_sequence: event.sequence,
                        },
                    );
                }
                if data.events.len() == 256 {
                    data.events.pop_front();
                }
                data.events.push_back(Arc::new(entry));
            }
            _ => {}
        }
    }
}
