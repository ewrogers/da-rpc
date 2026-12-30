use super::{
    observations::{batch, replacement, subscribed, wait_during},
    *,
};
use darpc_model::{
    ActionSource, FieldMapSelection, FieldMapUpdate, MovementStopReason, MovementUpdate,
};

fn at(x: i32, y: i32) -> ModelClientSnapshot {
    let mut snapshot = game_snapshot();
    let map = snapshot
        .character
        .as_mut()
        .unwrap()
        .location
        .as_mut()
        .unwrap();
    map.x = Some(x);
    map.y = Some(y);
    snapshot
}

#[tokio::test]
async fn step_and_face_send_one_cardinal_action() {
    routed(
        game_snapshot(),
        "walk_step",
        json!({"client":"silo","direction":"west"}),
        None,
        Some(CommandKind::Walk(WalkTarget::Direction(
            ModelDirection::West,
        ))),
    )
    .await;
    // The NPC is at (12,20). Prefer the larger axis, breaking ties horizontally.
    for (x, y, direction) in [
        (11, 22, ModelDirection::North),
        (12, 18, ModelDirection::South),
        (11, 21, ModelDirection::East),
        (14, 20, ModelDirection::West),
    ] {
        routed(
            at(x, y),
            "face_object",
            json!({"client":"42","object_id":3}),
            None,
            Some(CommandKind::Turn(direction)),
        )
        .await;
    }
}

#[tokio::test]
async fn approach_uses_the_nearest_open_tile_and_preserves_command_status() {
    let mut blocked = game_snapshot();
    let ModelWorldObject::Creature { is_solid, .. } = &mut blocked.objects.as_mut().unwrap()[1]
    else {
        unreachable!()
    };
    *is_solid = true;
    for (snapshot, args, x, y) in [
        (game_snapshot(), json!({"object_id":3}), 11, 20),
        (blocked, json!({"object_id":3}), 12, 21),
        (at(12, 25), json!({"object_id":3,"distance":2}), 12, 22),
        (game_snapshot(), json!({"object_id":4,"distance":0}), 13, 20),
    ] {
        let mut args = args;
        args["client"] = json!("42");
        let result = routed(
            snapshot,
            "walk_to_object",
            args.clone(),
            None,
            Some(CommandKind::Walk(WalkTarget::Destination { x, y })),
        )
        .await;
        assert_eq!(result["destination"], json!({"x":x,"y":y}));
        assert_eq!(result["map_id"], 3001);
        assert_eq!(result["object_id"], args["object_id"]);
        assert_eq!(result["instance_id"], "ab".repeat(16));
    }
}

#[tokio::test]
async fn approach_stays_in_bounds_and_never_dispatches_to_a_blocked_corner() {
    let mut snapshot = game_snapshot();
    let objects = snapshot.objects.as_mut().unwrap();
    let solid = |id, x, y| ModelWorldObject::Creature {
        id,
        kind: CreatureKind::Npc,
        is_solid: true,
        sprite: None,
        name: None,
        x,
        y,
        direction: ModelDirection::South,
    };
    *objects = vec![solid(3, 0, 0), solid(5, 0, 1), solid(6, 1, 0)];
    let args = json!({"client":"42","object_id":3});
    let reply = routed(snapshot.clone(), "walk_to_object", args.clone(), None, None).await;
    assert_eq!(reply["error"]["code"], "no_approach_tile");
    snapshot.objects.as_mut().unwrap().pop();
    routed(
        snapshot,
        "walk_to_object",
        args,
        None,
        Some(CommandKind::Walk(WalkTarget::Destination { x: 1, y: 0 })),
    )
    .await;
}

#[tokio::test]
async fn already_in_range_absent_and_same_tile_do_not_dispatch() {
    let args = json!({"client":"42","object_id":3});
    let reply = routed(at(12, 21), "walk_to_object", args.clone(), None, None).await;
    assert_eq!(reply["state"], "already_in_range");
    assert_eq!(reply["distance"], 1);
    assert!(reply.get("command_id").is_none());
    assert_eq!(reply["observation"]["instance_id"], "ab".repeat(16));
    let reply = routed(at(12, 20), "face_object", args.clone(), None, None).await;
    assert_eq!(reply["error"]["code"], "same_tile");
    let reply = routed(
        game_snapshot(),
        "walk_to_object",
        json!({"client":"42","object_id":3,"distance":0}),
        None,
        None,
    )
    .await;
    assert_eq!(reply["error"]["code"], "no_approach_tile");

    let mut unavailable = game_snapshot();
    unavailable.objects = None;
    let mut gone = game_snapshot();
    gone.objects.as_mut().unwrap().clear();
    let mut unknown = game_snapshot();
    unknown
        .character
        .as_mut()
        .unwrap()
        .location
        .as_mut()
        .unwrap()
        .x = None;
    for snapshot in [unavailable, gone, unknown, at(-1, 3), at(100, 12)] {
        for tool in ["face_object", "walk_to_object"] {
            let reply = routed(snapshot.clone(), tool, args.clone(), None, None).await;
            assert_eq!(reply["error"]["code"], "object_position_unavailable");
        }
    }
}

#[tokio::test]
async fn malformed_navigation_arguments_send_no_requests() {
    let (sender, receiver) = mpsc::sync_channel(1);
    let app = enabled(state().with_command_sender(sender));
    for (tool, mut args) in [
        ("walk_step", json!({"direction":"northeast"})),
        ("walk_step", json!({"direction":"north","x":2})),
        ("walk_to_object", json!({"object_id":0})),
        ("walk_to_object", json!({"object_id":3,"distance":-1})),
        ("face_object", json!({"object_id":0})),
        (
            "select_field_map_destination",
            json!({"revision":0,"destination_index":0}),
        ),
        (
            "select_field_map_destination",
            json!({"revision":11,"destination_index":256}),
        ),
        (
            "select_field_map_destination",
            json!({"revision":11,"destination_index":0,"checksum":42}),
        ),
        (
            "wait_for",
            json!({"condition":"walking_stopped","command_id":0}),
        ),
        (
            "wait_for",
            json!({"condition":"object_in_range","object_id":3,"distance":256}),
        ),
        ("wait_for", json!({"condition":"object_in_range"})),
        (
            "wait_for",
            json!({"condition":"object_disappeared","object_id":0}),
        ),
        (
            "wait_for",
            json!({"condition":"field_map_opened","index":3}),
        ),
    ] {
        args["client"] = json!("42");
        let reply = rpc(&app, "tools/call", json!({"name":tool,"arguments":args})).await;
        assert!(
            reply["error"].is_object() || reply["result"]["isError"] == true,
            "{args}: {reply}"
        );
        assert!(receiver.try_recv().is_err(), "{args}");
    }
}

#[tokio::test]
async fn selection_refreshes_the_panel_and_rejects_invalid_or_repeated_choices() {
    let args = json!({"client":"42","revision":11,"destination_index":0});
    let fresh = Some(SnapshotFreshness::Fresh);
    routed(
        game_snapshot(),
        "select_field_map_destination",
        args.clone(),
        fresh,
        Some(CommandKind::SelectFieldMapDestination(
            FieldMapSelectionCommand {
                revision: 11,
                destination_index: 0,
            },
        )),
    )
    .await;
    let mut closed = game_snapshot();
    closed.active_field_map = None;
    let mut submitted = game_snapshot();
    submitted.active_field_map.as_mut().unwrap().selection = Some(FieldMapSelection {
        destination_index: 0,
    });
    for (snapshot, args, code) in [
        (
            game_snapshot(),
            json!({"client":"42","revision":10,"destination_index":0}),
            "stale_field_map",
        ),
        (
            game_snapshot(),
            json!({"client":"42","revision":11,"destination_index":1}),
            "invalid_field_map_destination",
        ),
        (closed, args.clone(), "field_map_unavailable"),
        (submitted, args, "field_map_selection_submitted"),
    ] {
        let reply = routed(snapshot, "select_field_map_destination", args, fresh, None).await;
        assert_eq!(reply["error"]["code"], code, "{reply}");
    }
}

fn stopped(source: ActionSource, reason: MovementStopReason) -> StateUpdate {
    StateUpdate::Movement(MovementUpdate::Stopped {
        source,
        current: ModelTilePosition { x: 11, y: 22 },
        destination: Some(ModelTilePosition { x: 12, y: 22 }),
        reached_destination: Some(false),
        reason,
    })
}

#[tokio::test]
async fn walking_stopped_filters_by_the_original_walk_and_keeps_the_exact_stop_event() {
    let matching = ActionSource::Command { command_id: 9 };
    let reply = wait_during(
        json!({"client":"42","condition":"walking_stopped","command_id":9,"timeout_ms":500}),
        vec![batch(vec![
            stopped(ActionSource::Client, MovementStopReason::Cancelled),
            stopped(
                ActionSource::Command { command_id: 8 },
                MovementStopReason::Replaced,
            ),
            stopped(matching, MovementStopReason::Obstructed),
            StateUpdate::Movement(MovementUpdate::Started {
                source: ActionSource::Client,
                current: ModelTilePosition { x: 11, y: 22 },
                destination: None,
            }),
        ])],
    )
    .await;
    assert_eq!(reply["reason"], "obstructed", "{reply}");
    assert_eq!(reply["observation"]["event_sequence"], 5);
    assert_eq!(reply["source"], json!({"kind":"command","command_id":9}));
    assert_eq!(reply["current"], json!({"x":11,"y":22}));
    assert_eq!(reply["destination"], json!({"x":12,"y":22}));
    assert_eq!(reply["reached_destination"], false);
}

#[tokio::test]
async fn walking_stopped_requires_an_event_and_handles_unattributed_stops() {
    let args = json!({"client":"42","condition":"walking_stopped","timeout_ms":15});
    let reply = call(&enabled(state()), "wait_for", args).await;
    assert_eq!(reply["structuredContent"]["error"]["code"], "wait_timeout");
    let reply = wait_during(
        json!({"client":"42","condition":"walking_stopped","timeout_ms":500}),
        vec![batch(vec![StateUpdate::Movement(
            MovementUpdate::Stopped {
                source: ActionSource::Unknown,
                current: ModelTilePosition { x: 11, y: 22 },
                destination: None,
                reached_destination: None,
                reason: MovementStopReason::Completed,
            },
        )])],
    )
    .await;
    assert_eq!(reply["reason"], "completed");
    assert_eq!(reply["source"]["kind"], "unknown");
    assert_eq!(reply.get("destination"), Some(&Value::Null));
    assert_eq!(reply.get("reached_destination"), Some(&Value::Null));
}

#[tokio::test]
async fn object_in_range_counts_cardinal_steps_and_tracks_both_positions() {
    let args = json!({"client":"42","condition":"object_in_range","object_id":3,"timeout_ms":500});
    let mut approaching = at(11, 21); // Diagonal is two steps.
    approaching.revision = 4;
    let mut adjacent = at(11, 20);
    adjacent.revision = 5;
    adjacent.character.as_mut().unwrap().is_walking = true;
    let reply = wait_during(
        args.clone(),
        vec![replacement(approaching), replacement(adjacent)],
    )
    .await;
    assert_eq!(reply["distance"], 1, "{reply}");
    assert_eq!(reply["object_id"], 3);
    assert_eq!(reply["observation"]["revision"], 5);
    let mut moved = game_snapshot().objects.unwrap().remove(2);
    let ModelWorldObject::Creature { y, .. } = &mut moved else {
        unreachable!()
    };
    *y = 22;
    let reply = wait_during(
        args.clone(),
        vec![batch(vec![StateUpdate::Object(ObjectUpdate::Moved(moved))])],
    )
    .await;
    assert_eq!(reply["distance"], 1, "{reply}");
    let mut other_map = at(12, 21);
    other_map
        .character
        .as_mut()
        .unwrap()
        .location
        .as_mut()
        .unwrap()
        .id += 1;
    let reply = wait_during(args, vec![replacement(other_map)]).await;
    assert_eq!(reply["error"]["code"], "map_changed");
    for (snapshot, threshold, expected) in [(game_snapshot(), 4, 3), (at(12, 20), 0, 0)] {
        let reply = call(&enabled(state_with_snapshot(snapshot)), "wait_for",
            json!({"client":"42","condition":"object_in_range","object_id":3,"distance":threshold,"timeout_ms":50})).await;
        assert_eq!(reply["structuredContent"]["distance"], expected, "{reply}");
    }
}

#[tokio::test]
async fn disappearance_requires_a_known_view_and_ignores_changes_in_order() {
    let args =
        json!({"client":"42","condition":"object_disappeared","object_id":3,"timeout_ms":500});
    let mut unknown = game_snapshot();
    unknown.objects = None;
    let mut gone = game_snapshot();
    gone.objects.as_mut().unwrap().remove(2);
    gone.revision = 5;
    let reply = wait_during(
        args.clone(),
        vec![replacement(unknown.clone()), replacement(gone.clone())],
    )
    .await;
    assert_eq!(reply["object_id"], 3);
    assert_eq!(reply["observation"]["revision"], 5);
    let reply = call(
        &enabled(state_with_snapshot(gone.clone())),
        "wait_for",
        args,
    )
    .await;
    assert_eq!(reply["structuredContent"]["object_id"], 3);
    let mut reordered = game_snapshot();
    reordered.objects.as_mut().unwrap().reverse();
    let reply = wait_during(
        json!({"client":"42","condition":"object_disappeared","timeout_ms":500}),
        vec![replacement(reordered), replacement(gone)],
    )
    .await;
    assert_eq!(reply["object_id"], 3);
    for mut args in [
        json!({"condition":"object_disappeared","object_id":3}),
        json!({"condition":"object_in_range","object_id":3,"distance":100}),
    ] {
        args["client"] = json!("42");
        args["timeout_ms"] = json!(20);
        let reply = call(
            &enabled(state_with_snapshot(unknown.clone())),
            "wait_for",
            args,
        )
        .await;
        assert_eq!(reply["structuredContent"]["error"]["code"], "wait_timeout");
    }
}

#[tokio::test]
async fn field_map_opened_returns_the_panel_revision_immediately_or_on_open() {
    let args = json!({"client":"42","condition":"field_map_opened","timeout_ms":500});
    let reply = call(&enabled(state()), "wait_for", args.clone()).await;
    assert_eq!(reply["structuredContent"]["field_map_revision"], 11);
    let mut closed = game_snapshot();
    let mut panel = closed.active_field_map.take().unwrap();
    panel.revision = 23;
    let (state, mut registry) = state_and_registry_with_snapshot(closed);
    let app = enabled(state.clone());
    let (reply, ()) = tokio::join!(call(&app, "wait_for", args), async {
        subscribed(&state, 1).await;
        commit_change(
            &state,
            &mut registry,
            batch(vec![StateUpdate::FieldMap(FieldMapUpdate::Opened(panel))]),
        );
    });
    assert_eq!(
        reply["structuredContent"]["field_map_revision"], 23,
        "{reply}"
    );
    assert_eq!(
        reply["structuredContent"]["observation"]["event_sequence"],
        3
    );
}
