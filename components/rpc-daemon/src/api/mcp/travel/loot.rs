//! One guarded tile request. The server chooses the item on a stack.
use super::{
    ApiError, ClientSnapshot, Position, Server, commands, conflict, position, prior_character,
    snapshot, wait, walk,
};
use crate::{
    api::mcp::loot::{available, ground, on_tile},
    commands::{CommandStatus, SnapshotFreshness, interaction},
};
use darpc_model::{CharacterSnapshot, SequenceNumber};
use rmcp::schemars;
use serde::{Deserialize, Serialize};
use std::{num::NonZeroU32, time::Duration};

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(in crate::api::mcp) struct Collect {
    client: String,
    object_id: NonZeroU32,
    /// Allow the server to choose any item on the target tile.
    #[serde(default)]
    allow_stacked: bool,
}

#[derive(Serialize)]
pub(in crate::api::mcp) struct Report {
    object_id: u32,
    tile: Position,
    items_on_tile: usize,
    pub(in crate::api::mcp) command: CommandStatus,
    outcome: Outcome,
    evidence: Option<Evidence>,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    CommandFailed,
    Unconfirmed,
    GainObserved,
}

#[derive(Serialize)]
struct Evidence {
    target_disappeared: bool,
    gold_delta: i64,
    inventory_quantity_delta: Option<i64>,
}

fn quantity(c: &CharacterSnapshot) -> Option<i64> {
    Some(
        c.inventory
            .as_ref()?
            .iter()
            .filter(|i| (1..=darpc_protocol::MAX_ITEM_SLOT).contains(&i.slot))
            .map(|i| i64::from(i.quantity))
            .sum(),
    )
}

pub(super) fn guard(
    pid: u32,
    initial: &ClientSnapshot,
    s: &ClientSnapshot,
    id: u32,
    allow_stacked: bool,
) -> Result<(), ApiError> {
    let item = ground(s, id)
        .filter(|item| Some(*item) == ground(initial, id))
        .ok_or_else(|| {
            conflict(
                pid,
                "ground_item_changed",
                "Ground item is missing, moved or changed",
            )
        })?;
    if !allow_stacked && on_tile(s, item.position()) != 1 {
        return Err(conflict(
            pid,
            "stacked_ground_items",
            "Multiple drops occupy the tile. The server chooses which to pick up",
        ));
    }
    match s.character.as_ref().and_then(available) {
        Some(0) => Err(conflict(
            pid,
            "inventory_full",
            "Pickup requires a free inventory slot",
        )),
        None => Err(conflict(
            pid,
            "inventory_unavailable",
            "A current inventory is required",
        )),
        Some(_) => Ok(()),
    }
}

pub(in crate::api::mcp) async fn collect(server: &Server, q: Collect) -> Result<Report, ApiError> {
    let (identity, initial) = snapshot::resolve(&server.state, &q.client)?;
    let pid = identity.pid;
    let id = q.object_id.get();
    let start = position(pid, &initial)?;
    walk::check(pid, &initial, &initial, start)?;
    guard(pid, &initial, &initial, id, q.allow_stacked)?;
    let goal = super::follow::target(pid, &initial, id)?;
    let (_, mut permit) = server.travel.reserve(identity, None)?;
    let approach = async {
        let kind = walk::LegKind::Collect {
            object_id: id,
            target: goal,
            allow_stacked: q.allow_stacked,
        };
        let here = walk::approach(server, identity, &initial, goal, kind).await?;
        let fresh =
            commands::snapshot_for(&server.state, identity, SnapshotFreshness::Fresh).await?;
        walk::check(pid, &initial, &fresh, here)?;
        guard(pid, &initial, &fresh, id, q.allow_stacked)?;
        if here != goal && !here.adjacent(goal) {
            return Err(conflict(
                pid,
                "pickup_out_of_range",
                "The drop is no longer within one cardinal step",
            ));
        }
        Ok(fresh)
    };
    let fresh = tokio::select! {
        biased;
        ()=server.shutdown.clone().cancelled()=>return Err(wait::stream_error(pid)),
        _=permit.cancel.changed()=>return Err(conflict(pid,"travel_cancelled","Collection cancelled before pickup")),
        result=tokio::time::timeout(Duration::from_secs(30),approach)=>result.map_err(|_|conflict(pid,"approach_timeout","Could not approach the item in 30 seconds"))??,
    };
    // Subscribe before submission to catch a response that races the command reply.
    let (_, mut updates) = server.state.subscribe_observations();
    let command = interaction::pick_up_for(&server.state, identity, &fresh, goal.tile()).await?;
    let mut report = Report {
        object_id: id,
        tile: goal,
        items_on_tile: on_tile(&fresh, (goal.x, goal.y)),
        outcome: if command.is_error() {
            Outcome::CommandFailed
        } else {
            Outcome::Unconfirmed
        },
        command,
        evidence: None,
    };
    if report.command.is_error() {
        return Ok(report);
    }
    let observe = async {
        while let Ok(registry) = updates.recv().await {
            let Ok(client) = wait::selected(&registry, identity) else {
                break;
            };
            let Ok(s) = snapshot::current(client) else {
                break;
            };
            let Some(before) = prior_character(Some(&fresh), s) else {
                break;
            };
            if position(pid, s)
                .ok()
                .is_none_or(|p| p.map_id != goal.map_id)
            {
                break;
            }
            if s.event_sequence != fresh.event_sequence
                && !SequenceNumber::new(s.event_sequence)
                    .is_after(SequenceNumber::new(fresh.event_sequence))
            {
                continue;
            }
            let Some(after) = s.character.as_ref() else {
                break;
            };
            let Some(objects) = s.objects.as_ref() else {
                continue;
            };
            let target_disappeared = !objects.iter().any(|o| o.id() == id);
            let gold_delta = i64::from(after.gold) - i64::from(before.gold);
            let inventory_quantity_delta =
                quantity(after).zip(quantity(before)).map(|(a, b)| a - b);
            report.evidence = Some(Evidence {
                target_disappeared,
                gold_delta,
                inventory_quantity_delta,
            });
            if target_disappeared
                && (gold_delta > 0 || inventory_quantity_delta.is_some_and(|d| d > 0))
            {
                report.outcome = Outcome::GainObserved;
                break;
            }
        }
    };
    let _ = tokio::time::timeout(Duration::from_secs(2), observe).await;
    Ok(report)
}
