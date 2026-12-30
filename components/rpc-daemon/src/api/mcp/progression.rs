//! Character counters and daemon-local training baselines.
use super::{ApiError, ApiState, snapshot};
use crate::{
    api::resolve_client,
    registry::{ClientIdentity, ClientSnapshotStatus, Gains},
    state::{CharacterProgression, ObservationMetadata},
};
use axum::http::StatusCode;
use darpc_model::{CharacterSnapshot, ClientLifecycle, ClientSnapshot};
use rmcp::schemars;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Instant,
};

fn character(pid: u32, game: &ClientSnapshot) -> Result<&CharacterSnapshot, ApiError> {
    game.character
        .as_ref()
        .filter(|_| game.lifecycle == ClientLifecycle::InGame)
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::CONFLICT,
                "character_unavailable",
                "An in-game character is required",
                Some(pid),
            )
        })
}

#[derive(Serialize)]
pub(super) struct Progress {
    observation: ObservationMetadata,
    #[serde(flatten)]
    progression: CharacterProgression,
}

pub(super) fn read(state: &ApiState, client: &str) -> Result<Progress, ApiError> {
    let (id, game) = snapshot::resolve(state, client)?;
    Ok(Progress {
        observation: ObservationMetadata::from_model(id.pid, &game),
        progression: character(id.pid, &game)?.progression.into(),
    })
}

#[derive(Clone, Copy, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(super) enum AbilityKind {
    Skill,
    Spell,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Query {
    client: String,
    kind: Option<AbilityKind>,
    /// Exact learned name, ignoring ASCII case.
    name: Option<String>,
}

#[derive(Serialize)]
struct Entry {
    slot: u8,
    name: Option<String>,
    level: u8,
    max_level: u8,
}

#[derive(Serialize)]
pub(super) struct Books {
    skills: Option<Vec<Entry>>,
    spells: Option<Vec<Entry>>,
}

#[derive(Serialize)]
pub(super) struct Training {
    observation: ObservationMetadata,
    #[serde(flatten)]
    books: Books,
}

pub(super) fn valid_name(name: Option<&str>) -> bool {
    name.is_none_or(|n| !n.trim().is_empty() && n.len() <= crate::commands::MAX_SKILL_NAME_BYTES)
}

fn matches(name: Option<&str>, filter: Option<&str>) -> bool {
    filter.is_none_or(|f| name.is_some_and(|n| n.eq_ignore_ascii_case(f)))
}

impl Books {
    pub(super) fn read(
        c: &CharacterSnapshot,
        kind: Option<AbilityKind>,
        name: Option<&str>,
    ) -> Self {
        let skills = c
            .skillbook
            .as_ref()
            .filter(|_| kind != Some(AbilityKind::Spell))
            .map(|book| {
                book.iter()
                    .filter(|s| matches(s.name.as_deref(), name))
                    .map(|s| Entry {
                        slot: s.slot,
                        name: s.name.clone(),
                        level: s.level,
                        max_level: s.max_level,
                    })
                    .collect()
            });
        let spells = c
            .spellbook
            .as_ref()
            .filter(|_| kind != Some(AbilityKind::Skill))
            .map(|book| {
                book.iter()
                    .filter(|s| matches(s.name.as_deref(), name))
                    .map(|s| Entry {
                        slot: s.slot,
                        name: s.name.clone(),
                        level: s.level,
                        max_level: s.max_level,
                    })
                    .collect()
            });
        Self { skills, spells }
    }

    pub(super) fn improvements(&self, old: &Self) -> Vec<Improvement> {
        let mut changes = Vec::new();
        for (kind, before, after) in [
            (AbilityKind::Skill, &old.skills, &self.skills),
            (AbilityKind::Spell, &old.spells, &self.spells),
        ] {
            let (Some(before), Some(after)) = (before, after) else {
                continue;
            };
            for entry in after {
                let Some(name) = entry.name.as_deref().filter(|n| !n.is_empty()) else {
                    continue;
                };
                // Slots can move. Only compare names unique in both observations.
                let same = |s: &&Entry| matches(s.name.as_deref(), Some(name));
                let mut prior = before.iter().filter(same);
                if let Some(p) = prior.next()
                    && entry.level > p.level
                    && prior.next().is_none()
                    && after.iter().filter(same).count() == 1
                {
                    changes.push(Improvement {
                        kind,
                        name: name.to_owned(),
                        slot: entry.slot,
                        previous_level: p.level,
                        level: entry.level,
                    });
                }
            }
        }
        changes
    }
}

#[derive(Serialize)]
pub(super) struct Improvement {
    kind: AbilityKind,
    name: String,
    slot: u8,
    previous_level: u8,
    level: u8,
}

pub(super) fn abilities(state: &ApiState, q: Query) -> Result<Training, ApiError> {
    let (id, game) = snapshot::resolve(state, &q.client)?;
    if !valid_name(q.name.as_deref()) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_ability_name",
            "Supply a nonblank learned name within the client limit",
            Some(id.pid),
        ));
    }
    Ok(Training {
        observation: ObservationMetadata::from_model(id.pid, &game),
        books: Books::read(character(id.pid, &game)?, q.kind, q.name.as_deref()),
    })
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Start {
    client: String,
    /// Replace an existing session for this character.
    #[serde(default)]
    reset: bool,
}

#[derive(Clone, Default)]
pub(super) struct Sessions(Arc<Mutex<BTreeMap<ClientIdentity, Baseline>>>);

struct Baseline {
    start: Instant,
    started_at_unix_ms: i64,
    gains: Gains,
    progression: darpc_model::CharacterProgression,
    gold: u32,
    books: Books,
}

#[derive(Serialize)]
pub(super) struct Stats {
    observation: ObservationMetadata,
    started_at_unix_ms: i64,
    elapsed_ms: u64,
    observation_gaps: u64,
    start_level: u8,
    level: u8,
    start_ability_level: u8,
    ability_level: u8,
    experience: Change,
    ability_points: Option<Change>,
    gold: Change,
    improvements: Vec<Improvement>,
}

#[derive(Serialize)]
struct Change {
    start: u32,
    current: u32,
    gained: u64,
    net: i64,
    gained_per_hour: Option<f64>,
    net_per_hour: Option<f64>,
}

impl Sessions {
    pub(super) fn start(&self, state: &ApiState, q: Start) -> Result<Stats, ApiError> {
        self.sample(state, &q.client, Some(q.reset))
    }
    pub(super) fn stats(&self, state: &ApiState, client: &str) -> Result<Stats, ApiError> {
        self.sample(state, client, None)
    }
    fn sample(
        &self,
        state: &ApiState,
        client: &str,
        start: Option<bool>,
    ) -> Result<Stats, ApiError> {
        let mut sessions = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let registry = state.snapshot();
        sessions.retain(|id, b| {
            registry.clients.iter().any(|r| {
                r.identity == Some(*id)
                    && r.status == ClientSnapshotStatus::Connected
                    && r.gains.same_epoch(&b.gains)
            })
        });
        let r = resolve_client(&registry, client)?;
        let id = snapshot::connected(r)?;
        let game = snapshot::current(r)?;
        let c = character(id.pid, game)?;
        if c.id.is_none() {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "character_unavailable",
                "Wait for a character ID",
                Some(id.pid),
            ));
        }
        let now = Instant::now();
        let p = c.progression;
        let g = &r.gains;
        if start.is_some_and(|reset| reset || !sessions.contains_key(&id)) {
            sessions.insert(
                id,
                Baseline {
                    start: now,
                    started_at_unix_ms: chrono::Utc::now().timestamp_millis(),
                    gains: g.clone(),
                    progression: p,
                    gold: c.gold,
                    books: Books::read(c, None, None),
                },
            );
        }
        let b = sessions.get(&id).ok_or_else(|| {
            ApiError::new(
                StatusCode::CONFLICT,
                "session_not_started",
                "Call start_session for this character first",
                Some(id.pid),
            )
        })?;
        let elapsed_ms = u64::try_from(now.duration_since(b.start).as_millis()).unwrap_or(u64::MAX);
        let change = |start: u32, current: u32, gained: u64| {
            let net = i64::from(current) - i64::from(start);
            let rate =
                |value: f64| (elapsed_ms > 0).then(|| value * 3_600_000.0 / elapsed_ms as f64);
            Change {
                start,
                current,
                gained,
                net,
                gained_per_hour: rate(gained as f64),
                net_per_hour: rate(net as f64),
            }
        };
        let old = b.progression;
        Ok(Stats {
            observation: ObservationMetadata::from_model(id.pid, game),
            started_at_unix_ms: b.started_at_unix_ms,
            elapsed_ms,
            observation_gaps: g.gaps - b.gains.gaps,
            start_level: old.level,
            level: p.level,
            start_ability_level: old.ability_level,
            ability_level: p.ability_level,
            experience: change(
                old.experience,
                p.experience,
                g.experience - b.gains.experience,
            ),
            ability_points: old
                .ability_points
                .zip(p.ability_points)
                .map(|(a, z)| change(a, z, g.ability_points - b.gains.ability_points)),
            gold: change(b.gold, c.gold, g.gold - b.gains.gold),
            improvements: Books::read(c, None, None).improvements(&b.books),
        })
    }
}
