use super::terrain::Fixture;
use super::*;

async fn wait(c: &Client, id: &Value, name: &str) -> Value {
    let result = c
        .tool(
            "wait_for",
            json!({"patrol_id":id,"condition":name,"timeout_ms":1800}),
        )
        .await;
    assert_eq!(result["condition"], name, "{result}");
    assert_eq!(result["patrol_id"], *id);
    result
}

#[tokio::test]
async fn preview_modes_and_validation_never_move() {
    let f = Fixture::new();
    let c = f.client();
    for (mode, count) in [("once", 2), ("loop", 3), ("reverse", 3)] {
        let p = c
            .tool(
                "plan_patrol",
                json!({"mode":mode,"stops":[{"tile":{"x":11,"y":22}},{"tile":{"x":12,"y":22}}]}),
            )
            .await;
        assert_eq!(p["legs"].as_array().map(Vec::len), Some(count), "{p}");
        assert_eq!(p["legs"][1]["steps"], 1);
        if count == 3 {
            assert_eq!(p["legs"][2]["destination"]["x"], 11);
        }
    }
    for q in [
        json!({"stops":[]}),
        json!({"stops":[{"tile":{"x":11,"y":22},"waypoint":"foo"}]}),
        json!({"mode":"loop","stops":[{"tile":{"x":11,"y":22}}]}),
        json!({"stops":[{"tile":{"x":11,"y":22},"dwell_ms":60001}]}),
    ] {
        assert_eq!(
            c.tool("start_patrol", q).await["error"]["code"],
            "invalid_travel"
        );
    }
    assert!(c.requests.try_recv().is_err());
}

#[tokio::test]
async fn exact_step_and_replay_after_completion() {
    let f = Fixture::new();
    let mut c = f.client();
    let j = c
        .tool("start_patrol", json!({"stops":[{"tile":{"x":12,"y":22}}]}))
        .await;
    let id = &j["patrol_id"];
    wait(&c, id, "patrol_started").await;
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
    wait(&c, id, "patrol_completed").await;
    assert_eq!(
        wait(&c, id, "patrol_waypoint_reached").await["waypoint_index"],
        1
    );
    assert_eq!(
        wait(&c, id, "patrol_lap_completed").await["completed_laps"],
        1
    );
    assert_eq!(wait(&c, id, "patrol_stopped").await["state"], "completed");
    assert_eq!(
        c.tool("get_patrol_status", json!({})).await["patrol"]["state"],
        "completed"
    );
    assert!(c.requests.try_recv().is_err());
}

#[tokio::test]
async fn pause_resumes_dwell_and_cancel_releases_slot() {
    let f = Fixture::new();
    let c = f.client();
    let j = c
        .tool(
            "start_patrol",
            json!({"stops":[{"tile":{"x":11,"y":22},"dwell_ms":350},{"tile":{"x":12,"y":22}}]}),
        )
        .await;
    let id = &j["patrol_id"];
    wait(&c, id, "patrol_waypoint_reached").await;
    assert_eq!(
        c.tool("follow_object", json!({"object_id":3})).await["error"]["code"],
        "travel_busy"
    );
    assert_eq!(
        c.tool("pause_patrol", json!({"patrol_id":1,"paused":true}))
            .await["error"]["code"],
        "patrol_not_active"
    );
    c.tool("pause_patrol", json!({"patrol_id":id,"paused":true}))
        .await;
    wait(&c, id, "patrol_paused").await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(c.requests.try_recv().is_err());
    c.tool("pause_patrol", json!({"patrol_id":id,"paused":false}))
        .await;
    c.walk(step(3001)).await;
    let _ = tokio::join!(
        c.tool("stop_walking", json!({})),
        c.accept_walk(WalkTarget::Cancel)
    );
    assert_eq!(wait(&c, id, "patrol_stopped").await["reason"], "cancelled");
}

#[tokio::test]
async fn wall_blocks_without_movement() {
    let f = Fixture::new();
    let c = f.client();
    let j = c
        .tool("start_patrol", json!({"stops":[{"tile":{"x":11,"y":21}}]}))
        .await;
    assert_eq!(
        wait(&c, &j["patrol_id"], "patrol_blocked").await["reason"],
        "no_walk_route"
    );
    assert!(c.requests.try_recv().is_err());
}

#[tokio::test]
async fn saved_stops_are_map_bound_even_while_paused() {
    let f = Fixture::new();
    let mut c = f.client();
    c.save("Home").await;
    let q = json!({"stops":[{"waypoint":"Home","dwell_ms":5000}]});
    let j = c.tool("start_patrol", q.clone()).await;
    let id = &j["patrol_id"];
    wait(&c, id, "patrol_waypoint_reached").await;
    c.tool("pause_patrol", json!({"patrol_id":id,"paused":true}))
        .await;
    wait(&c, id, "patrol_paused").await;
    c.commit(vec![arrived(3002, 11, 22)]);
    assert_eq!(
        wait(&c, id, "patrol_stopped").await["reason"],
        "map_changed"
    );
    assert_eq!(
        c.tool("plan_patrol", q).await["error"]["code"],
        "invalid_travel"
    );
    assert!(c.requests.try_recv().is_err());
}

#[tokio::test]
async fn temporary_blocker_clearing_allows_replanning() {
    let f = Fixture::new();
    let mut c = f.client();
    let mut s = c.snapshot();
    let ModelWorldObject::Creature { x, y, .. } = &mut s.objects.as_mut().unwrap()[2] else {
        unreachable!()
    };
    *x = 12;
    *y = 22;
    s.revision += 1;
    commit_change(&c.state, &mut c.registry, observations::replacement(s));
    let j = c
        .tool("start_patrol", json!({"stops":[{"tile":{"x":12,"y":22}}]}))
        .await;
    tokio::time::timeout(Duration::from_secs(2), async {
        while c.tool("get_patrol_status", json!({})).await["patrol"]["state"] != "replanning" {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let mut s = c.snapshot();
    s.objects.as_mut().unwrap().remove(2);
    s.revision += 1;
    commit_change(&c.state, &mut c.registry, observations::replacement(s));
    c.walk(step(3001)).await;
    c.commit(vec![obstruction(OURS)]);
    wait(&c, &j["patrol_id"], "patrol_blocked").await;
    assert!(c.requests.try_recv().is_err());
}

#[tokio::test]
async fn repeat_modes_honor_lap_limit_and_filtered_replay() {
    for mode in ["loop", "reverse"] {
        let f = Fixture::new();
        let mut c = f.client();
        let j=c.tool("start_patrol",json!({"mode":mode,"max_laps":2,"stops":[{"tile":{"x":11,"y":22}},{"tile":{"x":12,"y":22}}]})).await;
        let id = &j["patrol_id"];
        let steps = if mode == "loop" { 3 } else { 4 };
        for i in 0..steps {
            let (from, to) = if i % 2 == 0 {
                (HERE, DOOR)
            } else {
                (DOOR, HERE)
            };
            c.walk(WalkTarget::Route(
                WalkRoute::new(
                    3001,
                    &[
                        RouteTile {
                            x: u16::try_from(from.x).unwrap(),
                            y: 22,
                        },
                        RouteTile {
                            x: u16::try_from(to.x).unwrap(),
                            y: 22,
                        },
                    ],
                )
                .unwrap(),
            ))
            .await;
            c.commit(vec![
                StateUpdate::Movement(MovementUpdate::Started {
                    source: OURS,
                    current: from,
                    destination: Some(to),
                }),
                StateUpdate::Location(LocationUpdate {
                    x: to.x,
                    y: to.y,
                    map: None,
                }),
                StateUpdate::Movement(MovementUpdate::Stopped {
                    source: OURS,
                    current: to,
                    destination: Some(to),
                    reached_destination: Some(true),
                    reason: MovementStopReason::Completed,
                }),
            ]);
            c.refresh().await;
        }
        assert_eq!(wait(&c, id, "patrol_completed").await["completed_laps"], 2);
        let replay=c.tool("wait_for",json!({"condition":"patrol_waypoint_reached","patrol_id":id,"waypoint_index":2,"lap":1,"timeout_ms":500})).await;
        assert_eq!(replay["lap"], 1, "{replay}");
        assert_eq!(replay["target"]["x"], 12);
        assert!(c.requests.try_recv().is_err());
    }
}
