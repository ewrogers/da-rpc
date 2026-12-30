use super::*;
use observations::{batch, replacement, wait_during};

fn route_args() -> Value {
    json!({"client":"42","map_id":3001,"tiles":[{"x":11,"y":22},{"x":12,"y":22}]})
}

#[tokio::test]
async fn exact_route_checks_map_origin_bounds_and_edges_before_one_submission() {
    routed(
        idle(),
        "walk_route",
        route_args(),
        None,
        Some(CommandKind::Walk(step(3001))),
    )
    .await;
    for tiles in [
        json!([]),
        json!([{"x":10,"y":22}]),
        json!([{"x":11,"y":22},{"x":12,"y":23}]),
        json!([{"x":11,"y":22},{"x":13,"y":22}]),
        json!([{"x":11,"y":22},{"x":12,"y":22},{"x":11,"y":22}]),
        json!([{"x":11,"y":22},{"x":-1,"y":0}]),
        json!([{"x":11,"y":22},{"x":100,"y":22}]),
        json!(vec![json!({"x":11,"y":22}); 257]),
    ] {
        rejected(idle(), "walk_route", json!({"map_id":3001,"tiles":tiles})).await;
    }
    let mut wrong = route_args();
    wrong["map_id"] = json!(3002);
    rejected(idle(), "walk_route", wrong).await;
    for name in ["walking_started", "walking_route_changed"] {
        rejected(idle(), "wait_for", json!({"condition":name,"command_id":0})).await;
    }
}

#[tokio::test]
async fn route_submissions_and_probes_exclude_each_other() {
    let mut client = Client::new();
    let app = client.app.clone();
    let (result, ()) = tokio::join!(call(&app, "record_map_exit", delayed_probe()), async {
        client.walk(step(3001)).await;
        let busy = client.tool("walk_route", route_args()).await;
        assert_eq!(busy["error"]["code"], "travel_busy", "{busy}");
        client.commit(vec![started(), at_door(), arrived(3002, 4, 5)]);
    });
    assert_eq!(result["structuredContent"]["state"], "pending_confirmation");
    client.commit(vec![arrived(3001, 11, 22)]);
    let (accepted, ()) = tokio::join!(client.tool("walk_route", route_args()), async {
        let request = client.receive().await;
        let busy = client.tool("travel_to", json!({"map_id":3001})).await;
        assert_eq!(busy["error"]["code"], "travel_busy");
        request
            .reply
            .send(accepted(CommandKind::Walk(step(3001))))
            .unwrap();
    });
    assert_eq!(accepted["state"], "accepted");
    assert_eq!(client.status().await["state"], "idle");
    assert!(client.requests.try_recv().is_err());
}

#[tokio::test]
async fn movement_waits_filter_by_command_and_capture_the_matching_update_in_a_batch() {
    for (condition, first, next) in [
        (
            "walking_started",
            StateUpdate::Movement(MovementUpdate::Started {
                source: ActionSource::Client,
                current: HERE,
                destination: None,
            }),
            started(),
        ),
        (
            "walking_route_changed",
            StateUpdate::PlannedRoute(darpc_model::PlannedRoute {
                source: ActionSource::Command { command_id: 12 },
                generation: 8,
                tiles: vec![],
            }),
            planned(),
        ),
    ] {
        let result = wait_during(
            json!({"client":"42","condition":condition,"command_id":13,"timeout_ms":500}),
            vec![batch(vec![first, next])],
        )
        .await;
        assert_eq!(result["condition"], condition, "{result}");
        assert_eq!(result["source"]["command_id"], 13);
        assert_eq!(result["observation"]["event_sequence"], 4);
        if condition == "walking_started" {
            assert_eq!(result["current"], json!({"x":11,"y":22}));
            assert_eq!(result["destination"], json!({"x":12,"y":22}));
        } else {
            assert_eq!(result["tiles"], route_args()["tiles"]);
            assert_eq!(result["generation"], 1);
        }
    }
    let cleared = StateUpdate::PlannedRoute(darpc_model::PlannedRoute {
        source: ActionSource::Client,
        generation: 2,
        tiles: vec![],
    });
    let result = wait_during(
        json!({"client":"42","condition":"walking_route_changed","timeout_ms":400}),
        vec![batch(vec![cleared])],
    )
    .await;
    assert_eq!(result["tiles"], json!([]));
    assert_eq!(result["source"]["kind"], "client");
}

#[tokio::test]
async fn reachability_and_gateway_deletion_preserve_waypoints_and_other_directions() {
    let mut client = Client::new();
    client.save("Home").await;
    client.learn(3001, 3002).await;
    client.save("Bank").await;
    client.learn(3002, 3003).await;
    client.learn(3003, 3001).await;
    let maps = client.tool("get_reachable_maps", json!({})).await;
    assert_eq!(
        maps,
        json!({"from_map_id":3001,"maps":[
            {"map_id":3002,"crossings":1,"waypoints":["Bank"]},
            {"map_id":3003,"crossings":2,"waypoints":[]}
        ]})
    );
    let gate = client.tool("get_map_exits", json!({})).await["exits"][0].clone();
    let approach = client.tool("get_tile_info", json!({"x":11,"y":22})).await;
    assert_eq!(approach["waypoints"], json!(["Home"]));
    assert_eq!(approach["gateways"][0]["role"], "approach");
    assert_eq!(approach["gateways"][1]["role"], "arrival");
    let door = client.tool("get_tile_info", json!({"x":12,"y":22})).await;
    assert_eq!(door["gateways"], json!([{"role":"exit","gateway":gate}]));
    let mut wrong = gate.clone();
    wrong["arrival"]["x"] = json!(8);
    let stale = client
        .tool("delete_map_exit", json!({"gateway":wrong}))
        .await;
    assert_eq!(stale["error"]["code"], "stale_gateway");
    assert_eq!(client.tool("get_reachable_maps", json!({})).await, maps);
    let delete = json!({"gateway":gate});
    assert_eq!(client.tool("delete_map_exit", delete.clone()).await, gate);
    assert_eq!(
        client.tool("delete_map_exit", delete).await["error"]["code"],
        "stale_gateway"
    );
    assert_eq!(
        client.tool("get_reachable_maps", json!({})).await["maps"],
        json!([])
    );
    let other = client
        .tool("get_reachable_maps", json!({"map_id":3002}))
        .await;
    assert_eq!(
        other["maps"][1],
        json!({"map_id":3001,"crossings":2,"waypoints":["Home"]})
    );
    assert_eq!(
        client.tool("get_waypoints", json!({})).await["waypoints"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        client.tool("plan_travel", json!({"waypoint":"Bank"})).await["error"]["code"],
        "no_travel_route"
    );
    assert!(client.requests.try_recv().is_err());
}

#[tokio::test]
async fn tile_contents_exclude_self_and_only_count_other_solid_actors() {
    let mut scene = idle();
    let mut own = scene.objects.as_ref().unwrap()[0].clone();
    let ModelWorldObject::Player { id, x, y, .. } = &mut own else {
        unreachable!()
    };
    *id = 1234;
    *x = 11;
    *y = 22;
    scene.objects.as_mut().unwrap().push(own);
    let app = enabled(state_with_snapshot(scene));
    for (x, y, occupied, id) in [
        (11, 22, false, None),
        (12, 22, false, None),
        (10, 20, true, Some(1)),
        (11, 20, false, Some(2)),
        (12, 20, true, Some(3)),
        (13, 20, false, Some(4)),
    ] {
        let info = call(&app, "get_tile_info", json!({"client":"42","x":x,"y":y})).await;
        let data = &info["structuredContent"];
        assert_eq!(data["occupied"], occupied, "{data}");
        assert_eq!(data["objects"][0]["id"], json!(id));
        assert_eq!(
            data["objects"].as_array().unwrap().len(),
            usize::from(id.is_some())
        );
        assert!(data["objects"][0].get("profile").is_none());
        let condition = if occupied {
            "tile_occupied"
        } else {
            "tile_unoccupied"
        };
        let hit = call(
            &app,
            "wait_for",
            json!({"client":"42","condition":condition,"x":x,"y":y,"timeout_ms":200}),
        )
        .await;
        let outcome = &hit["structuredContent"];
        assert_eq!(outcome["condition"], condition, "{hit}");
        assert_eq!(outcome["map_id"], 3001);
        assert_eq!(outcome["x"], x);
        assert_eq!(outcome["y"], y);
    }
}

#[tokio::test]
async fn unknown_tiles_never_imply_vacancy_and_waits_stay_on_the_starting_map() {
    let mut unavailable = idle();
    unavailable.objects = None;
    for (scene, x, y) in [(unavailable, 11, 22), (idle(), 75, 50)] {
        let app = enabled(state_with_snapshot(scene));
        let info = call(&app, "get_tile_info", json!({"client":"42","x":x,"y":y})).await;
        assert_eq!(info["isError"], false);
        assert!(info["structuredContent"]["occupied"].is_null());
        assert!(info["structuredContent"]["objects"].is_null());
        for condition in ["tile_occupied", "tile_unoccupied"] {
            let hit = call(
                &app,
                "wait_for",
                json!({"client":"42","condition":condition,"x":x,"y":y,"timeout_ms":25}),
            )
            .await;
            assert_eq!(hit["structuredContent"]["error"]["code"], "wait_timeout");
        }
    }
    for condition in ["tile_occupied", "tile_unoccupied"] {
        let hit = wait_during(
            json!({"client":"42","condition":condition,"x":75,"y":50,"timeout_ms":300}),
            vec![batch(vec![arrived(3002, 75, 50)])],
        )
        .await;
        assert_eq!(hit["error"]["code"], "map_changed", "{hit}");
        rejected(
            idle(),
            "wait_for",
            json!({"condition":condition,"x":100,"y":22}),
        )
        .await;
    }
    rejected(idle(), "get_tile_info", json!({"x":100,"y":22})).await;
}

#[tokio::test]
async fn occupancy_waits_follow_changes_in_observed_nearby_tiles() {
    let mut scene = idle();
    let ModelWorldObject::Creature { y, .. } = &mut scene.objects.as_mut().unwrap()[2] else {
        unreachable!()
    };
    *y = 22;
    let occupied = wait_during(
        json!({"client":"42","condition":"tile_occupied","x":12,"y":22,"timeout_ms":300}),
        vec![replacement(scene)],
    )
    .await;
    assert_eq!(occupied["condition"], "tile_occupied", "{occupied}");
    let mut clear = idle();
    clear.objects.as_mut().unwrap().remove(2);
    let map = clear.character.as_mut().unwrap().location.as_mut().unwrap();
    map.x = Some(12);
    map.y = Some(21);
    let vacant = wait_during(
        json!({"client":"42","condition":"tile_unoccupied","x":12,"y":20,"timeout_ms":300}),
        vec![replacement(clear)],
    )
    .await;
    assert_eq!(vacant["condition"], "tile_unoccupied", "{vacant}");
}
