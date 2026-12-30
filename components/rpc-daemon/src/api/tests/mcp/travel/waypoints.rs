use super::*;

impl Client {
    pub(super) async fn save(&self, name: &str) -> Value {
        let (saved, ()) = tokio::join!(
            self.tool("save_waypoint", json!({"name":name})),
            self.refresh(),
        );
        saved
    }

    pub(super) async fn status(&self) -> Value {
        self.tool("get_travel_status", json!({})).await
    }
}

#[tokio::test]
async fn named_tiles_are_unique_filterable_and_independent_of_exits() {
    let mut client = Client::new();
    let saved = client.save("West Bank").await;
    assert_eq!(
        saved,
        json!({"name":"West Bank","position":{"map_id":3001,"x":11,"y":22}})
    );
    assert_eq!(client.save("WEST BANK").await, saved);
    client.commit(vec![arrived(3002, 11, 22)]);
    assert_eq!(
        client.save("west bank").await["error"]["code"],
        "waypoint_conflict"
    );
    let other = client.save("East Bank").await;
    let all = client.tool("get_waypoints", json!({"name":"bAnK"})).await;
    assert_eq!(all["waypoints"], json!([saved, other]));
    let filtered = client
        .tool("get_waypoints", json!({"name":"ban","map_id":3001}))
        .await;
    assert_eq!(filtered["waypoints"], json!([saved]));
    let target = json!({"waypoint":"west bank"});
    assert_eq!(
        client.tool("plan_travel", target.clone()).await["error"]["code"],
        "no_travel_route"
    );
    assert_eq!(
        client
            .tool("delete_waypoint", json!({"name":"WEST BANK"}))
            .await,
        saved
    );
    assert_eq!(
        client.tool("travel_to", target).await["error"]["code"],
        "waypoint_not_found"
    );
    assert_eq!(
        client.tool("get_waypoints", json!({})).await["waypoints"],
        json!([other])
    );
    assert!(client.requests.try_recv().is_err());
}

#[tokio::test]
async fn invalid_names_mixed_targets_and_bad_leg_numbers_never_move_the_client() {
    for (tool, args) in [
        ("save_waypoint", json!({"name":" Bank"})),
        ("save_waypoint", json!({"name":"x\ny"})),
        ("save_waypoint", json!({"name":"é".repeat(33)})),
        ("get_waypoints", json!({"name":""})),
        ("delete_waypoint", json!({"name":"missing"})),
        ("plan_travel", json!({})),
        ("plan_travel", json!({"waypoint":"town","map_id":3001})),
        ("travel_to", json!({"waypoint":"town","x":3,"y":4})),
        ("get_travel_status", json!({"travel_id":0})),
        (
            "wait_for",
            json!({"condition":"waypoint_reached","waypoint":"unknown"}),
        ),
        (
            "wait_for",
            json!({"condition":"travel_leg_completed","leg":0}),
        ),
        (
            "wait_for",
            json!({"condition":"travel_leg_completed","leg":34}),
        ),
        (
            "wait_for",
            json!({"condition":"travel_waiting_at_exit","leg":33}),
        ),
        ("wait_for", json!({"condition":"travel_cancelled","leg":1})),
    ] {
        rejected(idle(), tool, args).await;
    }
}

#[tokio::test]
async fn saving_requires_a_stable_stationary_tile() {
    let mut client = Client::new();
    let (failed, ()) = tokio::join!(
        client.tool("save_waypoint", json!({"name":"Bank"})),
        async {
            let request = client.receive().await;
            let mut fresh = client.snapshot();
            fresh
                .character
                .as_mut()
                .unwrap()
                .location
                .as_mut()
                .unwrap()
                .x = Some(12);
            request
                .reply
                .send(CommandReply::Snapshot(Box::new(fresh)))
                .unwrap();
        }
    );
    assert_eq!(failed["error"]["code"], "travel_state_changed");
    client.commit(vec![started()]);
    let moving = client.tool("save_waypoint", json!({"name":"Bank"})).await;
    assert_eq!(moving["error"]["code"], "waypoint_moving");
    assert_eq!(
        client.tool("get_waypoints", json!({})).await["waypoints"],
        json!([])
    );
    assert!(client.requests.try_recv().is_err());
}

#[tokio::test]
async fn waiting_for_a_waypoint_requires_the_saved_map_and_a_stop() {
    let mut client = Client::new();
    let saved = client.save("Bank").await;
    let args =
        json!({"client":"42","condition":"waypoint_reached","waypoint":"bank","timeout_ms":800});
    let here = client.tool("wait_for", args.clone()).await;
    assert_eq!(here["waypoint"], saved["name"], "{here}");
    client.commit(vec![arrived(3002, 11, 22)]);
    let app = client.app.clone();
    let (result, ()) = tokio::join!(call(&app, "wait_for", args), async {
        observations::subscribed(&client.state, 1).await;
        client.commit(vec![arrived(3001, 11, 22), started()]);
        client.commit(vec![StateUpdate::Movement(MovementUpdate::Stopped {
            source: OURS,
            current: HERE,
            destination: Some(HERE),
            reached_destination: Some(true),
            reason: MovementStopReason::Completed,
        })]);
    });
    let reached = &result["structuredContent"];
    assert_eq!(reached["map_id"], 3001, "{result}");
    assert_eq!(
        reached["observation"]["event_sequence"],
        client.snapshot().event_sequence
    );
    assert!(client.requests.try_recv().is_err());
}

#[tokio::test]
async fn a_timed_door_reports_the_stop_then_the_verified_landing_even_after_deletion() {
    let mut client = Client::new();
    let app = client.app.clone();
    let (result, ()) = tokio::join!(call(&app, "record_map_exit", delayed_probe()), async {
        client.walk(step(3001)).await;
        client.commit(vec![started(), at_door(), arrived(3002, 4, 5)]);
    });
    let probe = &result["structuredContent"];
    let saved = client.confirm(&probe["probe_id"], 3002).await;
    assert_eq!(saved["state"], "recorded", "{saved}");
    let waypoint = client.save("Shop").await;
    client.commit(vec![arrived(3001, 11, 22)]);
    assert_eq!(client.status().await, json!({"state":"idle"}));
    let args = json!({"waypoint":"shop"});
    let plan = client.tool("plan_travel", args.clone()).await;
    assert_eq!(plan["waypoint"], "Shop", "{plan}");
    assert_eq!(plan["destination"], json!({"x":4,"y":5}));
    let trip = client.tool("travel_to", args).await;
    let id = &trip["travel_id"];
    assert_eq!(trip["plan"], plan);
    client.walk(step(3001)).await;
    assert_eq!(
        client.tool("delete_waypoint", json!({"name":"Shop"})).await,
        waypoint
    );
    client.commit(vec![started(), at_door()]);
    let before = client.status().await;
    assert_eq!(before["phase"], "crossing", "{before}");
    assert_eq!(before["waiting_at_exit"], false);
    let (event, ()) = tokio::join!(
        call(
            &app,
            "wait_for",
            json!({"client":"42","condition":"travel_waiting_at_exit","leg":1,"timeout_ms":800})
        ),
        async {
            observations::subscribed(&client.state, 1).await;
            client.commit(vec![StateUpdate::Movement(MovementUpdate::Stopped {
                source: OURS,
                current: DOOR,
                destination: Some(DOOR),
                reached_destination: Some(true),
                reason: MovementStopReason::Completed,
            })]);
        }
    );
    let waiting = &event["structuredContent"];
    assert_eq!(waiting["travel_id"], *id, "{event}");
    assert_eq!(waiting["position"], saved["gateway"]["exit"]);
    let status = client.status().await;
    assert_eq!(status["state"], "running");
    assert_eq!(status["phase"], "waiting_at_exit");
    assert_eq!(status["current_leg"], 1);
    assert_eq!(status["current_gateway"], saved["gateway"]);
    assert_eq!(status["remaining_crossings"], 1);
    assert_eq!(status["waiting_at_exit"], true);
    client.commit(vec![arrived(3002, 4, 5)]);
    let done = client.outcome("travel_completed", id).await;
    assert_eq!(done["position"], waypoint["position"], "{done}");
    let leg = client.outcome("travel_leg_completed", id).await;
    assert_eq!(leg["position"], waypoint["position"]);
    assert_eq!(leg["leg"], 1);
    assert_eq!(leg["total_legs"], 1);
    assert_eq!(leg["remaining_crossings"], 0);
    let late = client.outcome("travel_waiting_at_exit", id).await;
    assert_eq!(late["position"], waiting["position"]);
    assert_eq!(
        late["observation"]["event_sequence"],
        waiting["observation"]["event_sequence"]
    );
    let missing = client
        .tool(
            "wait_for",
            json!({"condition":"travel_leg_completed","travel_id":id,"leg":2,"timeout_ms":200}),
        )
        .await;
    assert_eq!(missing["error"]["code"], "travel_completed");
    client.commit(vec![arrived(3001, 11, 22)]);
    let status = client.status().await;
    assert_eq!(status["position"], waypoint["position"]);
    assert_eq!(status["state"], "completed");
    assert_eq!(status["waiting_at_exit"], false);
    assert_eq!(status["completed_legs"], 1);
    assert!(status["current_leg"].is_null());
    assert_eq!(
        client.tool("get_map_exits", json!({})).await["exits"],
        json!([saved["gateway"]])
    );
    assert!(client.requests.try_recv().is_err());
}

#[tokio::test]
async fn already_there_is_a_zero_leg_trip_and_history_is_selected_by_id() {
    let client = Client::new();
    client.save("Home").await;
    let first = client.tool("travel_to", json!({"waypoint":"home"})).await;
    let id = &first["travel_id"];
    assert_eq!(
        client.outcome("travel_completed", id).await["travel_id"],
        *id
    );
    let second = client.tool("travel_to", json!({"map_id":3001})).await;
    client
        .outcome("travel_completed", &second["travel_id"])
        .await;
    assert_eq!(client.status().await["travel_id"], second["travel_id"]);
    let earlier = client
        .tool("get_travel_status", json!({"travel_id":id}))
        .await;
    assert_eq!(earlier["plan"], first["plan"]);
    assert_eq!(earlier["total_legs"], 0);
    assert_eq!(earlier["completed_legs"], 0);
    assert_eq!(
        client.outcome("travel_leg_completed", id).await["error"]["code"],
        "travel_completed"
    );
    let absent = client
        .tool("get_travel_status", json!({"travel_id":1}))
        .await;
    assert_eq!(absent["error"]["code"], "travel_not_found");
    let next = client
        .tool(
            "wait_for",
            json!({"condition":"travel_completed","timeout_ms":25}),
        )
        .await;
    assert_eq!(next["error"]["code"], "wait_timeout");
    assert!(client.requests.try_recv().is_err());
}
