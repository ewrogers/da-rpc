use super::*;

fn with_profile() -> ModelClientSnapshot {
    let mut snapshot = game_snapshot();
    let ModelWorldObject::Player { profile, .. } = &mut snapshot.objects.as_mut().unwrap()[0]
    else {
        panic!("expected the fixture player");
    };
    let mut inspected = player_profile();
    inspected.legend.push(ModelLegendMark {
        text: "Found the hidden grove".into(),
        tag: "Quest".into(),
        icon: ModelLegendIcon::Wizard,
        color: 7,
    });
    *profile = Some(Box::new(inspected));
    snapshot
}

#[tokio::test]
async fn default_keeps_visuals_and_skips_profiles_without_changing_full_or_rest() {
    let app = enabled(state_with_snapshot(with_profile()));
    let compact = call(&app, "get_nearby_objects", json!({"client":"42"})).await;
    let explicit = call(
        &app,
        "get_nearby_objects",
        json!({"client":"silo","detail":"compact"}),
    )
    .await;
    assert_eq!(compact, explicit);
    assert!(!compact.to_string().contains("hidden grove"));
    let full = call(
        &app,
        "get_nearby_objects",
        json!({"client":"42","detail":"full"}),
    )
    .await;
    let rest = app
        .oneshot(
            Request::get("/clients/42/objects")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(rest.status(), StatusCode::OK);
    let mut expected: Value =
        serde_json::from_slice(&to_bytes(rest.into_body(), 256 * 1024).await.unwrap()).unwrap();
    assert_eq!(full["structuredContent"], expected);
    let player = &mut expected["objects"][0];
    assert_eq!(player["visual"]["head_sprite"], 101);
    let profile = player.as_object_mut().unwrap().remove("profile").unwrap();
    assert_eq!(profile["equipment"][0]["slot"], "necklace");
    assert_eq!(profile["legend"][0]["tag"], "Quest");
    assert_eq!(compact["structuredContent"], expected);
}

#[tokio::test]
async fn object_filters_intersect_and_keep_observed_order() {
    let app = enabled(state_with_snapshot(with_profile()));
    let mixed = call(
        &app,
        "get_nearby_objects",
        json!({"client":"42","types":["item","npc","monster"]}),
    )
    .await;
    let data = &mixed["structuredContent"];
    let kinds: Vec<_> = data["objects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| &o["kind"])
        .collect();
    assert_eq!(kinds, ["monster", "mundane", "item"]);
    let one = call(
        &app,
        "get_nearby_objects",
        json!({"client":"42","detail":"full","types":["player"],"object_id":1}),
    )
    .await;
    let objects = &one["structuredContent"]["objects"];
    assert_eq!(objects.as_array().unwrap().len(), 1);
    assert_eq!(objects[0]["profile"]["identity"]["nation"], "mileth");
    let miss = call(
        &app,
        "get_nearby_objects",
        json!({"client":"42","types":["mundane"],"object_id":1}),
    )
    .await;
    assert_eq!(miss["structuredContent"]["objects"], json!([]));
    assert_eq!(
        miss["structuredContent"]["observation"],
        data["observation"]
    );
}

#[tokio::test]
async fn nearby_excludes_only_the_known_local_player_by_default() {
    let mut snapshot = game_snapshot();
    let objects = snapshot.objects.as_mut().unwrap();
    objects.push(ModelWorldObject::Player {
        id: 1234,
        name: None,
        x: 11,
        y: 22,
        direction: ModelDirection::East,
        is_hidden: true,
        visual: None,
        profile: None,
    });
    let app = enabled(state_with_snapshot(snapshot.clone()));
    let args = json!({"client":"42","types":["player"]});
    let result = call(&app, "get_nearby_objects", args.clone()).await;
    let players = result["structuredContent"]["objects"].as_array().unwrap();
    assert_eq!(players.len(), 1);
    assert_eq!(players[0]["id"], 1);
    let explicit = call(
        &app,
        "get_nearby_objects",
        json!({"client":"42","types":["player"],"include_self":false}),
    )
    .await;
    assert_eq!(result, explicit);
    let all = call(
        &app,
        "get_nearby_objects",
        json!({"client":"42","types":["player"],"include_self":true}),
    )
    .await;
    let players = all["structuredContent"]["objects"].as_array().unwrap();
    assert_eq!(players.len(), 2);
    assert_eq!(players[1]["id"], 1234);
    snapshot.character.as_mut().unwrap().id = None;
    let unknown = call(
        &enabled(state_with_snapshot(snapshot)),
        "get_nearby_objects",
        args,
    )
    .await;
    assert_eq!(unknown, all);
}

#[tokio::test]
async fn missing_visual_profile_and_object_collection_remain_distinct() {
    let mut snapshot = game_snapshot();
    let ModelWorldObject::Player { visual, .. } = &mut snapshot.objects.as_mut().unwrap()[0] else {
        panic!("expected the fixture player");
    };
    *visual = None;
    let app = enabled(state_with_snapshot(snapshot.clone()));
    let compact = call(
        &app,
        "get_nearby_objects",
        json!({"client":"42","object_id":1}),
    )
    .await;
    let player = &compact["structuredContent"]["objects"][0];
    assert_eq!(player.get("visual"), Some(&Value::Null));
    assert!(player.get("profile").is_none());
    let full = call(
        &app,
        "get_nearby_objects",
        json!({"client":"42","detail":"full"}),
    )
    .await;
    assert_eq!(
        full["structuredContent"]["objects"][0].get("profile"),
        Some(&Value::Null)
    );
    snapshot.objects = None;
    let unavailable = call(
        &enabled(state_with_snapshot(snapshot)),
        "get_nearby_objects",
        json!({"client":"42","types":["player"]}),
    )
    .await;
    assert_eq!(
        unavailable["structuredContent"].get("objects"),
        Some(&Value::Null)
    );
}

#[tokio::test]
async fn invalid_filters_are_rejected_instead_of_returning_every_object() {
    let app = enabled(state());
    for arguments in [
        json!({"client":"42","types":[]}),
        json!({"client":"42","types":["player","item","monster","mundane","npc"]}),
        json!({"client":"42","types":["dragon"]}),
        json!({"client":"42","types":"player"}),
        json!({"client":"42","object_id":-1}),
        json!({"client":"42","include_self":1}),
        json!({"client":"42","detail":"other"}),
        json!({"client":"42","unknown":true}),
    ] {
        let reply = rpc(
            &app,
            "tools/call",
            json!({"name":"get_nearby_objects","arguments":arguments}),
        )
        .await;
        assert!(
            reply["error"].is_object() || reply["result"]["isError"] == true,
            "{arguments}"
        );
    }
}
