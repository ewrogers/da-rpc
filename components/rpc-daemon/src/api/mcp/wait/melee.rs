use super::{
    ApiError, ClientIdentity, ClientSnapshot, Combat, Condition, EventObservation, Outcome,
    SequenceNumber, selected, snapshot, stream_error,
};
use crate::{
    api::{
        ApiState,
        mcp::{combat::visible_actor, melee},
    },
    commands::assail,
    registry::combat::Detail,
    state::prior_character,
};
use serde::Serialize;
use tokio::sync::broadcast;

pub(super) fn position(pid: u32, condition: &Condition, s: &ClientSnapshot) -> Option<Outcome> {
    match *condition {
        Condition::FacingDirection { direction } => {
            (melee::facing(s)?.0 == direction).then_some(Outcome::FacingDirection { direction })
        }
        Condition::FacingObject { object_id } => {
            let (_, tile) = melee::facing(s)?;
            let object_id = object_id.get();
            s.objects
                .as_ref()?
                .iter()
                .any(|o| o.id() == object_id && o.position() == (tile.x, tile.y))
                .then_some(Outcome::FacingObject { object_id })
        }
        Condition::TargetAdjacent { object_id } => {
            let object_id = object_id.get();
            (visible_actor(s, object_id)
                && super::navigation::object_distance(s, object_id) == Some(1))
            .then_some(Outcome::TargetAdjacent { object_id })
        }
        Condition::TargetAttackable { object_id } => {
            let object_id = object_id.get();
            melee::inspect(pid, s, object_id)?
                .attackable
                .then_some(Outcome::TargetAttackable { object_id })
        }
        _ => None,
    }
}

#[derive(Serialize)]
pub(super) struct Change {
    object_id: u32,
    previous_health_percent: u8,
    health_percent: u8,
    event_sequence: u32,
}

pub(super) fn health(
    condition: &Condition,
    old: Option<&ClientSnapshot>,
    s: &ClientSnapshot,
    data: &Combat,
) -> Option<Outcome> {
    let (id, increase) = match *condition {
        Condition::TargetHealthDecreased { object_id } => (object_id.get(), false),
        Condition::TargetHealthIncreased { object_id } => (object_id.get(), true),
        _ => return None,
    };
    prior_character(old, s)?;
    let baseline = SequenceNumber::new(old?.event_sequence);
    if !visible_actor(s, id) {
        return None;
    }
    data.events
        .iter()
        .filter(|e| e.object_id == id && SequenceNumber::new(e.event_sequence).is_after(baseline))
        .find_map(|e| {
            let Detail::Damage { health_percent } = e.detail else {
                return None;
            };
            let previous_health_percent = e.previous_health?;
            let change = Change {
                object_id: id,
                previous_health_percent,
                health_percent,
                event_sequence: e.event_sequence,
            };
            if increase {
                (health_percent > previous_health_percent)
                    .then_some(Outcome::TargetHealthIncreased(change))
            } else {
                (health_percent < previous_health_percent)
                    .then_some(Outcome::TargetHealthDecreased(change))
            }
        })
}

pub(super) async fn submitted(
    state: &ApiState,
    identity: ClientIdentity,
    condition: &Condition,
    events: Option<broadcast::Receiver<(ClientIdentity, u32, bool)>>,
) -> Result<(EventObservation, Outcome), ApiError> {
    let (Condition::AttackSubmitted { command_id }, Some(mut events)) = (condition, events) else {
        return std::future::pending().await;
    };
    let (command_id, executed) = if let Some(id) = command_id {
        (id.get(), false)
    } else {
        loop {
            let (source, id, executed) = events
                .recv()
                .await
                .map_err(|_| stream_error(identity.pid))?;
            if source == identity {
                break (id, executed);
            }
        }
    };
    if !executed {
        assail::confirm(state, identity, command_id).await?
    }
    let registry = state.snapshot();
    let s = snapshot::current(selected(&registry, identity)?)?;
    Ok((
        EventObservation::from_snapshot(identity.pid, identity, s),
        Outcome::AttackSubmitted { command_id },
    ))
}
