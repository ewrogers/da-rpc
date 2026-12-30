//! A bounded, single approach. Reuse the follow walker's exact-step checks.
use super::{
    ApiError, Position, Server, commands, conflict, follow, movement, position, snapshot, terrain,
    wait, walk,
};
use crate::api::mcp::melee::{Check, Target, require, unchanged};
use crate::commands::SnapshotFreshness;
use std::time::Duration;

pub(in crate::api::mcp) async fn approach(server: &Server, q: Target) -> Result<Check, ApiError> {
    let (identity, initial) = snapshot::resolve(&server.state, &q.client)?;
    let pid = identity.pid;
    let id = q.object_id.get();
    let mut here = position(pid, &initial)?;
    walk::check(pid, &initial, &initial, here)?;
    let goal = follow::target(pid, &initial, id)?;
    let moved = || {
        conflict(
            pid,
            "target_moved",
            "Target moved or changed during approach",
        )
    };
    let busy = || {
        conflict(
            pid,
            "stacked_target",
            "Multiple actors occupy the target tile",
        )
    };
    if require(pid, &initial, id)?.stacked && here != goal {
        return Err(busy());
    }
    let (_, mut permit) = server.travel.reserve(identity, None)?;
    let run = async {
        if !here.adjacent(goal) {
            let grid = terrain::Terrain::load(server, pid, &initial).await?;
            let game = initial.clone();
            let plan = tokio::task::spawn_blocking(move || {
                grid.search(
                    pid,
                    &game,
                    goal.tile(),
                    false,
                    terrain::GoalMode::Range { min: 1, max: 1 },
                )
            })
            .await
            .map_err(|_| wait::stream_error(pid))??;
            for tile in plan.tiles.iter().skip(1) {
                let next = Position {
                    map_id: here.map_id,
                    x: tile.x,
                    y: tile.y,
                };
                let kind = walk::LegKind::Approach {
                    object_id: id,
                    target: goal,
                };
                walk::walk(server, identity, &initial, here, next, kind).await?;
                here = next;
            }
        }
        let mut turned = None;
        loop {
            let fresh =
                commands::snapshot_for(&server.state, identity, SnapshotFreshness::Fresh).await?;
            walk::check(pid, &initial, &fresh, here)?;
            if !unchanged(&initial, &fresh, id) || !here.adjacent(goal) {
                return Err(moved());
            }
            let check = require(pid, &fresh, id)?;
            if check.stacked {
                return Err(busy());
            }
            if check.attackable {
                return Ok(check);
            }
            if let Some(deadline) = turned {
                if tokio::time::Instant::now() >= deadline {
                    return Err(conflict(
                        pid,
                        "facing_unconfirmed",
                        "Could not verify facing after the turn",
                    ));
                }
                tokio::time::sleep(Duration::from_millis(150)).await;
                continue;
            }
            let dir = check.required_direction.ok_or_else(moved)?;
            let status = movement::face_for(&server.state, identity, dir).await?;
            if status.is_error() {
                return Err(conflict(pid, "turn_failed", "The client rejected the turn"));
            }
            turned = Some(tokio::time::Instant::now() + Duration::from_secs(2));
        }
    };
    tokio::select! {
        biased;
        ()=server.shutdown.clone().cancelled()=>Err(wait::stream_error(pid)),
        _=permit.cancel.changed()=>Err(conflict(pid,"travel_cancelled","Approach cancelled")),
        result=tokio::time::timeout(Duration::from_secs(30),run)=>result.map_err(|_|conflict(pid,"approach_timeout","Approach or facing could not be verified in 30 seconds"))?,
    }
}
