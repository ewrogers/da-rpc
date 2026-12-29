use super::{
    observations::{batch, replacement, subscribed, wait_during},
    *,
};
use darpc_model::{ActionUpdate, CollectionChange, InventoryUpdate, StatusUpdate};

#[tokio::test]
async fn inventory_actions_route_once_to_the_selected_client() {
    let mut snapshot = game_snapshot();
    let inventory = snapshot
        .character
        .as_mut()
        .unwrap()
        .inventory
        .as_mut()
        .unwrap();
    let mut duplicate = inventory[0].clone();
    duplicate.slot = 59;
    inventory.push(duplicate);
    for (args, slot) in [
        (json!({"client":"silo", "name":"dARK bELT"}), 1),
        (json!({"client":"42", "slot":59}), 59),
    ] {
        routed(
            snapshot.clone(),
            "use_item",
            args,
            None,
            Some(CommandKind::UseItem(ItemSlot::new(slot).unwrap())),
        )
        .await;
    }
    routed(
        game_snapshot(),
        "unequip",
        json!({"client":"silo","slot":"armor"}),
        None,
        Some(CommandKind::Unequip(ModelEquipmentSlot::Armor)),
    )
    .await;
    routed(
        game_snapshot(),
        "pickup_item",
        json!({"client":"42","x":0,"y":79}),
        None,
        Some(CommandKind::PickupItem(TilePosition { x: 0, y: 79 })),
    )
    .await;
}

#[tokio::test]
async fn invalid_inventory_actions_never_reach_the_client() {
    let (sender, receiver) = mpsc::sync_channel(1);
    let app = enabled(state().with_command_sender(sender));
    for (tool, mut args) in [
        ("use_item", json!({})),
        ("use_item", json!({"slot":1,"name":"Dark Belt"})),
        ("use_item", json!({"slot":1,"quantity":1})),
        ("use_item", json!({"slot":0})),
        ("use_item", json!({"slot":60})),
        ("use_item", json!({"slot":2})),
        ("use_item", json!({"name":"  "})),
        ("use_item", json!({"name":"Missing"})),
        ("unequip", json!({"slot":"head"})),
        ("unequip", json!({"slot":2})),
        ("pickup_item", json!({"x":-1,"y":0})),
        ("pickup_item", json!({"x":100,"y":0})),
        ("pickup_item", json!({"x":11,"y":80})),
        ("pickup_item", json!({"x":11,"y":22,"object_id":4})),
    ] {
        args["client"] = json!("42");
        let reply = rpc(&app, "tools/call", json!({"name":tool,"arguments":args})).await;
        assert!(
            reply["error"].is_object() || reply["result"]["isError"] == true,
            "{args}: {reply}"
        );
        assert!(receiver.try_recv().is_err(), "{args}");
    }
    let mut unknown = game_snapshot();
    unknown.character.as_mut().unwrap().inventory = None;
    let result = call(
        &enabled(state_with_snapshot(unknown)),
        "use_item",
        json!({"client":"42","slot":1}),
    )
    .await;
    assert_eq!(
        result["structuredContent"]["error"]["code"],
        "client_state_unavailable"
    );
}

#[tokio::test]
async fn get_equipment_requests_a_recent_snapshot_in_the_rest_format() {
    let snapshot = game_snapshot();
    let expected = crate::state::Equipment::from_model(42, &snapshot);
    let result = routed(
        snapshot,
        "get_equipment",
        json!({"client":"silo"}),
        Some(SnapshotFreshness::Recent),
        None,
    )
    .await;
    assert_eq!(result, json!(expected));
}

#[tokio::test]
async fn exact_quantity_aggregates_names_across_slots_and_can_be_zero() {
    let mut snapshot = game_snapshot();
    let inventory = snapshot
        .character
        .as_mut()
        .unwrap()
        .inventory
        .as_mut()
        .unwrap();
    let mut second = inventory[0].clone();
    second.slot = 59;
    second.quantity = u32::MAX;
    inventory.push(second);
    let app = enabled(state_with_snapshot(snapshot));
    for mut args in [
        json!({"name":"DARK belt", "quantity":u64::from(u32::MAX)+3}),
        json!({"slot":1, "quantity":3}),
        json!({"slot":59, "quantity":u32::MAX}),
        json!({"slot":2, "quantity":0}),
        json!({"name":"Rum", "quantity":0}),
    ] {
        args["client"] = json!("42");
        args["condition"] = json!("item_quantity");
        args["timeout_ms"] = json!(100);
        let result = call(&app, "wait_for", args.clone()).await;
        assert_eq!(
            result["structuredContent"]["quantity"], args["quantity"],
            "{result}"
        );
    }
}

#[tokio::test]
async fn unknown_inventory_or_unidentified_items_do_not_prove_absence() {
    let mut unknown = game_snapshot();
    unknown.character.as_mut().unwrap().inventory = None;
    let mut unnamed = game_snapshot();
    unnamed
        .character
        .as_mut()
        .unwrap()
        .inventory
        .as_mut()
        .unwrap()[0]
        .name = None;
    for snapshot in [unknown, unnamed] {
        let app = enabled(state_with_snapshot(snapshot));
        let result = call(
            &app,
            "wait_for",
            json!({"client":"42","condition":"item_quantity",
            "name":"Rum","quantity":0,"timeout_ms":5}),
        )
        .await;
        assert_eq!(result["structuredContent"]["error"]["code"], "wait_timeout");
    }
}

#[tokio::test]
async fn item_quantity_observes_removal_and_gold_reports_signed_changes() {
    let before = game_snapshot().character.unwrap().inventory.unwrap().pop();
    let removed = StateUpdate::Inventory(InventoryUpdate {
        batch_index: 0,
        batch_count: 1,
        change: CollectionChange::Removed,
        slot: 1,
        before,
        after: None,
    });
    let data = wait_during(
        json!({"client":"42","condition":"item_quantity","name":"Dark Belt","quantity":0,"timeout_ms":500}),
        vec![batch(vec![removed])],
    ).await;
    assert_eq!(data["quantity"], 0, "{data}");
    assert_eq!(data["observation"]["event_sequence"], 3);

    let data = wait_during(
        json!({"client":"42","condition":"gold_changed","timeout_ms":500}),
        vec![batch(vec![StateUpdate::Status(StatusUpdate {
            gold: Some(40),
            ..StatusUpdate::default()
        })])],
    )
    .await;
    assert_eq!(data["previous_gold"], 99, "{data}");
    assert_eq!(data["gold"], 40);
    assert_eq!(data["delta"], -59);
    let fast = call(
        &enabled(state()),
        "wait_for",
        json!({"client":"42","condition":"gold_changed","from":40,"timeout_ms":100}),
    )
    .await;
    assert_eq!(fast["structuredContent"]["delta"], 59);
}

#[tokio::test]
async fn equipment_wait_skips_submissions_wear_and_unrelated_slots() {
    let request = batch(vec![StateUpdate::Action(
        ActionUpdate::EquipmentUnequipped {
            slot: ModelEquipmentSlot::Armor,
        },
    )]);
    let mut worn = game_snapshot();
    worn.revision = 5;
    worn.event_sequence = 3;
    let gear = worn.character.as_mut().unwrap().equipment.as_mut().unwrap();
    gear[0].durability -= 1;
    let mut ring = gear[0].clone();
    ring.slot = ModelEquipmentSlot::LeftRing;
    let mut other = worn.clone();
    other.revision += 1;
    other
        .character
        .as_mut()
        .unwrap()
        .equipment
        .as_mut()
        .unwrap()
        .push(ring.clone());
    let mut removed = other.clone();
    removed.revision += 1;
    removed.character.as_mut().unwrap().equipment = Some(vec![ring]);
    let data = wait_during(
        json!({"client":"42","condition":"equipment_changed","slot":"armor","timeout_ms":500}),
        vec![
            request,
            replacement(worn.clone()),
            replacement(other.clone()),
            replacement(removed),
        ],
    )
    .await;
    assert_eq!(data["slot"], "armor", "{data}");
    assert_eq!(data["observation"]["revision"], 7);
    let data = wait_during(
        json!({"client":"42","condition":"equipment_changed","timeout_ms":500}),
        vec![replacement(worn), replacement(other)],
    )
    .await;
    assert_eq!(data["slot"], "left_ring", "{data}");
}

#[tokio::test]
async fn unavailable_equipment_is_never_an_empty_slot() {
    let mut unknown = game_snapshot();
    unknown.character.as_mut().unwrap().equipment = None;
    let mut empty = game_snapshot();
    empty.character.as_mut().unwrap().equipment = Some(vec![]);
    let data = wait_during(
        json!({"client":"42","condition":"equipment_changed","timeout_ms":50}),
        vec![replacement(unknown), replacement(empty)],
    )
    .await;
    assert_eq!(data["error"]["code"], "wait_timeout", "{data}");
}

#[tokio::test]
async fn equipment_and_durability_waits_share_a_refresh_and_match_only_after_commit() {
    let (_, mut registry) = state_and_registry();
    let (events, _events) = mpsc::channel();
    let (sender, receiver) = mpsc::sync_channel(2);
    let state = ApiState::new(registry.snapshot(), Arc::new(FakeLifecycle), events)
        .with_command_sender(sender);
    let app = enabled(state.clone());
    let args = json!({"client":"silo","condition":"equipment_changed","timeout_ms":2500});
    let increased = json!({"client":"42","condition":"durability_increased","equipment_slot":"armor","timeout_ms":2500});
    let full = json!({"client":"42","condition":"durability_full","name":"Hy-Brasyl Armor","timeout_ms":2500});
    let (change, repair, maximum, ()) = tokio::join!(
        call(&app, "wait_for", args),
        call(&app, "wait_for", increased),
        call(&app, "wait_for", full),
        async {
            subscribed(&state, 3).await;
            let call = tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    if let Ok(call) = receiver.try_recv() {
                        break call;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            assert_eq!(call.identity, RegistryClientIdentity::from_hello(hello()));
            assert_eq!(
                call.operation,
                ClientOperation::Snapshot(SnapshotFreshness::Recent)
            );
            let mut changed = game_snapshot();
            let gear = changed
                .character
                .as_mut()
                .unwrap()
                .equipment
                .as_mut()
                .unwrap();
            gear[0].durability = gear[0].max_durability;
            gear.push(ModelEquipmentItem {
                slot: ModelEquipmentSlot::Helmet,
                name: Some("Helmet".into()),
                ..gear[0].clone()
            });
            call.reply
                .send(CommandReply::Snapshot(Box::new(changed.clone())))
                .unwrap();
            tokio::time::sleep(Duration::from_millis(25)).await;
            assert_eq!(state.observations.receiver_count(), 3);
            assert!(receiver.try_recv().is_err());
            commit_change(&state, &mut registry, replacement(changed));
        },
    );
    assert_eq!(change["structuredContent"]["slot"], "helmet", "{change}");
    assert_eq!(repair["structuredContent"]["delta"], 100, "{repair}");
    assert_eq!(
        maximum["structuredContent"]["equipment_slot"], "armor",
        "{maximum}"
    );
    assert_eq!(state.observations.receiver_count(), 0);
}
