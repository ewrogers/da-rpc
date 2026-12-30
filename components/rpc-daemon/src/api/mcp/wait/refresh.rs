//! Bound refresh requests across concurrent waits on the same client.
//! Only committed observations and events can satisfy a wait.

use super::{ApiError, ClientIdentity, ClientLifecycle, Condition, selected, snapshot};
use crate::{
    api::ApiState,
    commands::{self, SnapshotFreshness, legend},
};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::Instant;

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Kind {
    Arrival,
    Equipment,
    Legend,
}

impl Kind {
    pub(super) fn for_condition(condition: &Condition) -> Option<Self> {
        match condition {
            Condition::FacingDirection { .. }
            | Condition::FacingObject { .. }
            | Condition::TargetAttackable { .. }
            | Condition::TargetAdjacent { .. }
            | Condition::Arrived { .. } => Some(Self::Arrival),
            Condition::EquipmentChanged { .. }
            | Condition::DurabilityIncreased(_)
            | Condition::DurabilityFull(_) => Some(Self::Equipment),
            Condition::LegendMarkAdded(_)
            | Condition::LegendMarkChanged(_)
            | Condition::LegendMarkRemoved(_) => Some(Self::Legend),
            _ => None,
        }
    }

    fn interval(self) -> Duration {
        match self {
            Self::Arrival | Self::Equipment => Duration::from_millis(500),
            // Legend changes arrive on self-look. Allow the one-second result cache to expire.
            Self::Legend => Duration::from_secs(2),
        }
    }
}

#[derive(Clone, Default)]
pub(in crate::api::mcp) struct Refreshes(Arc<Mutex<BTreeMap<(ClientIdentity, Kind), Instant>>>);

impl Refreshes {
    fn reserve(&self, identity: ClientIdentity, kind: Kind) -> bool {
        let mut recent = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = Instant::now();
        recent.retain(|_, next| now < *next);
        if recent.contains_key(&(identity, kind)) {
            return false;
        }
        recent.insert((identity, kind), now + kind.interval());
        true
    }

    pub(super) async fn run(
        &self,
        state: &ApiState,
        identity: ClientIdentity,
        kind: Option<Kind>,
    ) -> ApiError {
        let Some(kind) = kind else {
            return std::future::pending().await;
        };
        loop {
            tokio::time::sleep(kind.interval()).await;
            if !self.reserve(identity, kind) {
                continue;
            }
            let result = match kind {
                // Walking can stop before the final coordinates commit, with
                // no later movement event to correct the cached position.
                Kind::Arrival => commands::snapshot_for(state, identity, SnapshotFreshness::Fresh)
                    .await
                    .map(|_| ()),
                Kind::Equipment => {
                    commands::snapshot_for(state, identity, SnapshotFreshness::Recent)
                        .await
                        .map(|_| ())
                }
                Kind::Legend => {
                    let in_game = {
                        let registry = state.snapshot();
                        selected(&registry, identity)
                            .and_then(snapshot::current)
                            .is_ok_and(|s| s.lifecycle == ClientLifecycle::InGame)
                    };
                    if !in_game {
                        continue;
                    }
                    legend::request(state, identity.pid, identity)
                        .await
                        .map(|_| ())
                }
            };
            if let Err(error) = result {
                return error;
            }
        }
    }
}
