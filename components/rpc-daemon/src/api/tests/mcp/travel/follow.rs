use super::terrain::Fixture;
use super::*;
use observations::{replacement, wait_during};

fn move_npc(c: &mut Client, x: i32, y: i32) {
    let mut s = c.snapshot();
    let ModelWorldObject::Creature { x: col, y: row, .. } = &mut s.objects.as_mut().unwrap()[2]
    else {
        unreachable!()
    };
    *col = x;
    *row = y;
    s.revision += 1;
    commit_change(&c.state, &mut c.registry, replacement(s));
}

async fn wait(c: &Client, name: &str, id: &Value) -> Value {
    let r = c
        .tool(
            "wait_for",
            json!({"condition":name,"follow_id":id,"timeout_ms":1200}),
        )
        .await;
    assert_eq!(r["condition"], name, "{r}");
    assert_eq!(r["follow_id"], *id);
    r
}

#[tokio::test]
async fn nearest_filters_preview_and_range_waits() {
    let f = Fixture::new();
    let c = f.client();
    let found = c
        .tool(
            "find_nearest_object",
            json!({"types":["npc"],"name":"INNKEEPER","max_distance":3}),
        )
        .await;
    assert_eq!(found["object"]["id"], 3, "{found}");
    assert_eq!(found["distance"], 3);
    assert!(
        c.tool(
            "find_nearest_object",
            json!({"types":["player"],"max_distance":2})
        )
        .await["object"]
            .is_null()
    );
    let plan = c.tool("plan_walk_to_object", json!({"object_id":3})).await;
    assert_eq!(plan["distance_to_target"], 1, "{plan}");
    assert_eq!(plan["steps"], 2);
    assert_eq!(plan["tiles"][1], json!({"x":12,"y":22}));
    let out = c
        .tool(
            "wait_for",
            json!({"condition":"object_out_of_range","object_id":3,"distance":2,"timeout_ms":300}),
        )
        .await;
    assert_eq!(out["distance"], 3);
    let mut s = idle();
    let ModelWorldObject::Creature { x, .. } = &mut s.objects.as_mut().unwrap()[2] else {
        unreachable!()
    };
    *x = 13;
    let moved = wait_during(
        json!({"client":"42","condition":"object_moved","object_id":3,"timeout_ms":500}),
        vec![replacement(s)],
    )
    .await;
    assert_eq!(moved["previous"]["x"], 12, "{moved}");
    assert_eq!(moved["current"]["x"], 13);
    assert!(c.requests.try_recv().is_err());
}

#[tokio::test]
async fn holding_excludes_trips_and_cancels_without_a_step() {
    let c = Client::new();
    let args = json!({"object_id":3,"max_distance":3});
    let started = c.tool("follow_object", args.clone()).await;
    let id = &started["follow_id"];
    assert!(id.is_number(), "{started}");
    wait(&c, "follow_started", id).await;
    assert_eq!(
        c.tool("follow_object", args).await["error"]["code"],
        "travel_busy"
    );
    assert_eq!(
        c.tool("travel_to", json!({"map_id":3001})).await["error"]["code"],
        "travel_busy"
    );
    let status = c.tool("get_follow_status", json!({})).await;
    assert_eq!(status["follow"]["distance"], 3);
    let (stop, ()) = tokio::join!(
        c.tool("stop_walking", json!({})),
        c.accept_walk(WalkTarget::Cancel)
    );
    assert_eq!(stop["state"], "accepted");
    assert_eq!(wait(&c, "follow_stopped", id).await["reason"], "cancelled");
    assert_eq!(
        c.tool("get_follow_status", json!({"follow_id":id})).await["follow"]["state"],
        "stopped"
    );
    assert!(c.requests.try_recv().is_err());
}

#[tokio::test]
async fn replans_after_target_moves_and_stops_on_loss() {
    let f = Fixture::new();
    let mut c = f.client();
    move_npc(&mut c, 12, 22);
    let job = c.tool("follow_object", json!({"object_id":3})).await;
    let id = &job["follow_id"];
    wait(&c, "follow_started", id).await;
    let moved = tokio::time::Instant::now();
    move_npc(&mut c, 13, 22);
    c.refresh().await;
    assert!(moved.elapsed() >= Duration::from_millis(600));
    c.accept_walk(step(3001)).await;
    let mut s = c.snapshot();
    s.objects.as_mut().unwrap().remove(2);
    commit_change(&c.state, &mut c.registry, replacement(s));
    let lost = wait(&c, "follow_target_lost", id).await;
    assert_eq!(lost["reason"], "follow_target_lost");
    wait(&c, "follow_stopped", id).await;
    assert!(c.requests.try_recv().is_err());
}

#[tokio::test]
async fn blocked_follow_replays_and_map_changes_release_the_slot() {
    let f = Fixture::new();
    let mut c = f.client();
    let job = c
        .tool(
            "follow_object",
            json!({"object_id":3,"min_distance":0,"max_distance":0}),
        )
        .await;
    let hit = wait(&c, "follow_blocked", &job["follow_id"]).await;
    assert_eq!(hit["reason"], "no_walk_route");
    wait(&c, "follow_started", &job["follow_id"]).await;
    let job = c
        .tool("follow_object", json!({"object_id":3,"max_distance":4}))
        .await;
    c.commit(vec![arrived(3002, 10, 10)]);
    assert_eq!(
        wait(&c, "follow_stopped", &job["follow_id"]).await["reason"],
        "map_changed"
    );
    assert!(c.requests.try_recv().is_err());
}

#[tokio::test]
async fn invalid_selectors_and_ranges_never_move() {
    for (tool, args) in [
        (
            "follow_object",
            json!({"object_id":3,"min_distance":3,"max_distance":2}),
        ),
        ("follow_object", json!({"object_id":1234})),
        ("follow_object", json!({"object_id":0})),
        ("find_nearest_object", json!({"types":[]})),
        ("find_nearest_object", json!({"name":" "})),
        ("plan_walk_to_object", json!({"object_id":9999})),
        (
            "wait_for",
            json!({"condition":"follow_stopped","follow_id":0}),
        ),
    ] {
        rejected(idle(), tool, args).await;
    }
}

#[tokio::test]
async fn fresh_target_change_discards_the_old_step() {
    let f = Fixture::new();
    let mut c = f.client();
    move_npc(&mut c, 13, 22);
    let job = c.tool("follow_object", json!({"object_id":3})).await;
    let read = c.receive().await;
    assert_eq!(
        read.operation,
        ClientOperation::Snapshot(SnapshotFreshness::Fresh)
    );
    move_npc(&mut c, 12, 22);
    read.reply
        .send(CommandReply::Snapshot(Box::new(c.snapshot())))
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let status = c.tool("get_follow_status", json!({})).await;
            if status["follow"]["state"] == "holding" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert!(c.requests.try_recv().is_err());
    c.commit(vec![arrived(3002, 1, 1)]);
    wait(&c, "follow_stopped", &job["follow_id"]).await;
}

#[tokio::test]
async fn completed_step_is_verified_before_replanning_in_a_new_direction() {
    let f = Fixture::new();
    let mut c = f.client();
    move_npc(&mut c, 13, 22);
    let job = c.tool("follow_object", json!({"object_id":3})).await;
    c.walk(step(3001)).await;
    c.commit(vec![
        started(),
        at_door(),
        StateUpdate::Movement(MovementUpdate::Stopped {
            source: OURS,
            current: DOOR,
            destination: Some(DOOR),
            reached_destination: Some(true),
            reason: MovementStopReason::Completed,
        }),
    ]);
    c.refresh().await;
    move_npc(&mut c, 12, 24);
    c.walk(WalkTarget::Route(
        WalkRoute::new(
            3001,
            &[RouteTile { x: 12, y: 22 }, RouteTile { x: 12, y: 23 }],
        )
        .unwrap(),
    ))
    .await;
    c.commit(vec![obstruction(OURS)]);
    wait(&c, "follow_blocked", &job["follow_id"]).await;
    assert!(c.requests.try_recv().is_err());
}

#[tokio::test]
async fn minimum_distance_backs_away_and_wrong_follow_ids_do_not_replay() {
    let f = Fixture::new();
    let mut c = f.client();
    move_npc(&mut c, 12, 22);
    let job = c
        .tool(
            "follow_object",
            json!({"object_id":3,"min_distance":2,"max_distance":3}),
        )
        .await;
    let id = &job["follow_id"];
    c.walk(WalkTarget::Route(
        WalkRoute::new(
            3001,
            &[RouteTile { x: 11, y: 22 }, RouteTile { x: 11, y: 23 }],
        )
        .unwrap(),
    ))
    .await;
    c.commit(vec![obstruction(OURS)]);
    wait(&c, "follow_blocked", id).await;
    let miss=c.tool("wait_for",json!({"condition":"follow_stopped","follow_id":id.as_u64().unwrap()+1,"timeout_ms":50})).await;
    assert_eq!(miss["error"]["code"], "wait_timeout");
}
