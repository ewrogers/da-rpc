//! Read-only projections of the selected client's committed combat observations.
use super::{ApiError, ApiState, Detail, movement, nearby::NearbyObject, snapshot};
use crate::{
    api::{invalid_object_query, resolve_client},
    registry::combat::{Combat, Event, Health, Kind},
    state::{ObservationMetadata, WorldObjectKind},
};
use darpc_model::{ClientSnapshot, WorldObject};
use rmcp::schemars;
use serde::{Deserialize, Serialize};
use std::{num::NonZeroU32, sync::Arc};

struct View {
    pid: u32,
    game: Arc<ClientSnapshot>,
    combat: Arc<Combat>,
}

impl View {
    fn read(state: &ApiState, client: &str) -> Result<Self, ApiError> {
        let registry = state.snapshot();
        let selected = resolve_client(&registry, client)?;
        snapshot::connected(selected)?;
        Ok(Self {
            pid: selected.pid,
            game: snapshot::current(selected)?.clone(),
            combat: selected.combat.clone(),
        })
    }
    fn objects(&self) -> Result<&[WorldObject], ApiError> {
        self.game.objects.as_deref().ok_or_else(|| {
            ApiError::new(
                axum::http::StatusCode::CONFLICT,
                "objects_unavailable",
                "No current object list",
                Some(self.pid),
            )
        })
    }
    fn project(&self, object: Option<&WorldObject>, detail: Detail) -> Reading {
        Reading {
            observation: ObservationMetadata::from_model(self.pid, &self.game),
            object: object.map(|o| NearbyObject::project(o, detail)),
            distance: object.and_then(|o| distance(&self.game, o)),
            health: object.and_then(|o| self.combat.health.get(&o.id()).copied()),
        }
    }
}

fn distance(game: &ClientSnapshot, o: &WorldObject) -> Option<u32> {
    let map = game.character.as_ref()?.location.as_ref()?;
    let (x, y) = o.position();
    Some(movement::tile_distance(map.x?, map.y?, x, y))
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct ObjectQuery {
    client: String,
    object_id: NonZeroU32,
    #[serde(default)]
    detail: Detail,
}

#[derive(Serialize)]
pub(super) struct Reading {
    observation: ObservationMetadata,
    object: Option<NearbyObject>,
    distance: Option<u32>,
    health: Option<Health>,
}

pub(super) fn object(state: &ApiState, q: ObjectQuery) -> Result<Reading, ApiError> {
    let v = View::read(state, &q.client)?;
    Ok(v.project(
        v.objects()?.iter().find(|o| o.id() == q.object_id.get()),
        q.detail,
    ))
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct EventQuery {
    client: String,
    /// Target ID, including actors that have since left view.
    object_id: Option<NonZeroU32>,
    kind: Option<Kind>,
    #[schemars(range(min = 1, max = 100))]
    limit: Option<u8>,
}

#[derive(Serialize)]
pub(super) struct History {
    observation: ObservationMetadata,
    events: Vec<Event>,
}

pub(super) fn events(state: &ApiState, q: EventQuery) -> Result<History, ApiError> {
    let limit = q.limit.unwrap_or(20);
    if !(1..=100).contains(&limit) {
        return Err(invalid_object_query("limit must be 1 to 100"));
    }
    let v = View::read(state, &q.client)?;
    let events = v
        .combat
        .events
        .iter()
        .rev()
        .filter(|e| {
            q.object_id.is_none_or(|id| id.get() == e.object_id)
                && q.kind.is_none_or(|k| k == e.kind())
        })
        .take(limit.into())
        .map(|e| e.as_ref().clone())
        .collect();
    Ok(History {
        observation: ObservationMetadata::from_model(v.pid, &v.game),
        events,
    })
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Actor {
    Player,
    Monster,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Lowest {
    client: String,
    #[schemars(length(min = 1, max = 2))]
    types: Option<Vec<Actor>>,
    /// Inclusive cardinal tile distance.
    max_distance: Option<u32>,
}

pub(super) fn lowest(state: &ApiState, q: Lowest) -> Result<Reading, ApiError> {
    let v = View::read(state, &q.client)?;
    let types = q
        .types
        .as_deref()
        .unwrap_or(&[Actor::Player, Actor::Monster]);
    if !(1..=2).contains(&types.len()) {
        return Err(invalid_object_query("Supply one or two actor types"));
    }
    let own = v.game.character.as_ref().and_then(|c| c.id);
    let best = v
        .objects()?
        .iter()
        .filter_map(|o| {
            if Some(o.id()) == own || !types.iter().any(|t| t.matches(o)) {
                return None;
            }
            let h = v.combat.health.get(&o.id())?;
            let d = distance(&v.game, o)?;
            q.max_distance
                .is_none_or(|max| d <= max)
                .then_some(((h.health_percent, d, o.id()), o))
        })
        .min_by_key(|(key, _)| *key);
    Ok(v.project(best.map(|(_, o)| o), Detail::Compact))
}

#[derive(Serialize)]
pub(super) struct Group {
    observation: ObservationMetadata,
    members: Option<Vec<Member>>,
}

#[derive(Serialize)]
pub(super) struct Member {
    pub(super) name: String,
    object_id: Option<u32>,
    distance: Option<u32>,
    pub(super) health: Option<Health>,
}

pub(super) fn members(game: &ClientSnapshot, combat: &Combat) -> Option<Vec<Member>> {
    let own = game.character.as_ref();
    let objects = game.objects.as_deref().unwrap_or_default();
    let mut members = Vec::new();
    for member in &game.group.as_ref()?.members {
        if own
            .and_then(|c| c.name.as_ref())
            .is_some_and(|n| n.eq_ignore_ascii_case(&member.name))
        {
            continue;
        }
        let mut matches = objects.iter().filter(|o| {
            matches!(o,WorldObject::Player{name:Some(name),id,..}
                if Some(*id)!=own.and_then(|c|c.id) && name.eq_ignore_ascii_case(&member.name))
        });
        // Ambiguous names must not transfer a meter to another player.
        let player = matches.next().filter(|_| matches.next().is_none());
        members.push(Member {
            name: member.name.clone(),
            object_id: player.map(WorldObject::id),
            distance: player.and_then(|p| distance(game, p)),
            health: player.and_then(|p| combat.health.get(&p.id()).copied()),
        });
    }
    Some(members)
}

pub(super) fn group(state: &ApiState, client: &str) -> Result<Group, ApiError> {
    let v = View::read(state, client)?;
    Ok(Group {
        observation: ObservationMetadata::from_model(v.pid, &v.game),
        members: members(&v.game, &v.combat),
    })
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Find {
    client: String,
    #[serde(flatten)]
    filter: TargetFilter,
    #[schemars(range(min = 1, max = 100))]
    limit: Option<u8>,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct TargetFilter {
    #[schemars(length(min = 1, max = 2))]
    types: Option<Vec<Actor>>,
    max_distance: Option<u32>,
    direction: Option<movement::ActionDirection>,
    #[schemars(range(max = 100))]
    health_below: Option<u8>,
    #[schemars(range(max = 100))]
    health_above: Option<u8>,
}

#[derive(Serialize)]
pub(super) struct Target {
    object: NearbyObject,
    distance: u32,
    direction: Option<movement::ActionDirection>,
    health: Option<Health>,
}

impl TargetFilter {
    pub(super) fn valid(&self) -> bool {
        self.types
            .as_ref()
            .is_none_or(|t| (1..=2).contains(&t.len()))
            && self.health_below.is_none_or(|v| v <= 100)
            && self.health_above.is_none_or(|v| v <= 100)
    }

    pub(super) fn matches<'a>(
        &'a self,
        game: &'a ClientSnapshot,
        data: &'a Combat,
    ) -> impl Iterator<Item = ((u32, u32), Target)> + 'a {
        let own = game.character.as_ref().and_then(|c| c.id);
        let types = self
            .types
            .as_deref()
            .unwrap_or(&[Actor::Player, Actor::Monster]);
        game.objects.iter().flatten().filter_map(move |o| {
            if Some(o.id()) == own || !types.iter().any(|t| t.matches(o)) {
                return None;
            }
            let map = game.character.as_ref()?.location.as_ref()?;
            let d = distance(game, o)?;
            let direction = super::navigation::bearing((map.x?, map.y?), o.position());
            let health = data.health.get(&o.id()).copied();
            if self.max_distance.is_some_and(|max| d > max)
                || self.direction.is_some_and(|dir| Some(dir) != direction)
                || self
                    .health_below
                    .is_some_and(|v| health.is_none_or(|h| h.health_percent >= v))
                || self
                    .health_above
                    .is_some_and(|v| health.is_none_or(|h| h.health_percent <= v))
            {
                return None;
            }
            Some((
                (d, o.id()),
                Target {
                    object: NearbyObject::project(o, Detail::Compact),
                    distance: d,
                    direction,
                    health,
                },
            ))
        })
    }
}

impl Actor {
    fn matches(&self, o: &WorldObject) -> bool {
        matches!(
            (self, WorldObjectKind::from(o)),
            (Self::Player, WorldObjectKind::Player) | (Self::Monster, WorldObjectKind::Monster)
        )
    }
}

#[derive(Serialize)]
pub(super) struct Targets {
    observation: ObservationMetadata,
    targets: Vec<Target>,
}

pub(super) fn find(state: &ApiState, q: Find) -> Result<Targets, ApiError> {
    let limit = q.limit.unwrap_or(20);
    if !(1..=100).contains(&limit) || !q.filter.valid() {
        return Err(invalid_object_query(
            "Supply one or two types, health percentages from 0 to 100 and limit from 1 to 100",
        ));
    }
    let v = View::read(state, &q.client)?;
    v.objects()?;
    let mut rows: Vec<_> = q.filter.matches(&v.game, &v.combat).collect();
    rows.sort_unstable_by_key(|r| r.0);
    Ok(Targets {
        observation: ObservationMetadata::from_model(v.pid, &v.game),
        targets: rows.into_iter().take(limit.into()).map(|r| r.1).collect(),
    })
}

#[derive(Serialize)]
pub(super) struct CastStatus {
    observation: ObservationMetadata,
    is_casting: Option<bool>,
    active: Option<crate::registry::combat::Progress>,
    last: Option<crate::registry::combat::Finished>,
}

pub(super) fn cast_status(state: &ApiState, client: &str) -> Result<CastStatus, ApiError> {
    let v = View::read(state, client)?;
    Ok(CastStatus {
        observation: ObservationMetadata::from_model(v.pid, &v.game),
        is_casting: v.game.character.as_ref().map(|c| c.is_casting),
        active: v.combat.active.clone(),
        last: v.combat.last.clone(),
    })
}

pub(super) fn visible_actor(game: &ClientSnapshot, id: u32) -> bool {
    game.character.as_ref().and_then(|c| c.id) != Some(id)
        && game
            .objects
            .iter()
            .flatten()
            .any(|o| o.id() == id && (Actor::Player.matches(o) || Actor::Monster.matches(o)))
}
