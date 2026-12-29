use super::{
    observations::{batch, replacement, wait_during},
    *,
};
use darpc_model::ActionUpdate;

#[tokio::test]
async fn transfers_refresh_once_and_submit_the_requested_amount_and_target() {
    let tile = TransferTarget::Tile(TilePosition { x: 0, y: 79 });
    let object = |id| TransferTarget::Object(std::num::NonZeroU32::new(id).unwrap());
    let slot = ItemSlot::new(1).unwrap();
    for (tool, mut args, command) in [
        (
            "drop_item",
            json!({"slot":1,"x":0,"y":79}),
            CommandKind::DropItem(ItemTransfer {
                slot,
                quantity: 1,
                target: tile,
            }),
        ),
        (
            "drop_gold",
            json!({"amount":99,"x":0,"y":79}),
            CommandKind::DropGold(GoldTransfer {
                amount: 99,
                target: tile,
            }),
        ),
        (
            "give_item",
            json!({"name":"dark belt","quantity":2,"target":"InnKeeper"}),
            CommandKind::GiveItem(ItemTransfer {
                slot,
                quantity: 2,
                target: object(3),
            }),
        ),
        (
            "give_item",
            json!({"slot":1,"target":2}),
            CommandKind::GiveItem(ItemTransfer {
                slot,
                quantity: 1,
                target: object(2),
            }),
        ),
        (
            "give_gold",
            json!({"amount":3,"target":"eidolon"}),
            CommandKind::GiveGold(GoldTransfer {
                amount: 3,
                target: object(1),
            }),
        ),
        (
            "give_gold",
            json!({"amount":8,"target":3}),
            CommandKind::GiveGold(GoldTransfer {
                amount: 8,
                target: object(3),
            }),
        ),
    ] {
        args["client"] = json!("silo");
        routed(
            game_snapshot(),
            tool,
            args,
            Some(SnapshotFreshness::Fresh),
            Some(command),
        )
        .await;
    }
}

async fn rejected(snapshot: ModelClientSnapshot, name: &str, mut args: Value) {
    let (sender, receiver) = mpsc::sync_channel(1);
    let app = enabled(state_with_snapshot(snapshot).with_command_sender(sender));
    args["client"] = json!("42");
    if name == "wait_for" {
        args["timeout_ms"] = json!(30);
    }
    let reply = rpc(&app, "tools/call", json!({"name":name,"arguments":args})).await;
    assert!(
        reply["error"].is_object() || reply["result"]["isError"] == true,
        "{args}: {reply}"
    );
    assert_ne!(
        reply["result"]["structuredContent"]["error"]["code"], "wait_timeout",
        "{args}"
    );
    assert!(receiver.try_recv().is_err(), "{args}");
}

#[tokio::test]
async fn invalid_transfers_do_not_request_a_refresh_or_send_a_command() {
    for (tool, args) in [
        ("drop_item", json!({"slot":0,"x":1,"y":1})),
        ("drop_item", json!({"slot":1,"x":1,"y":1,"target":2})),
        ("drop_item", json!({"name":" ","x":1,"y":1})),
        (
            "drop_item",
            json!({"slot":1,"name":"Dark Belt","x":1,"y":1}),
        ),
        ("drop_item", json!({"slot":1,"quantity":0,"x":1,"y":1})),
        ("drop_item", json!({"slot":1,"quantity":4,"x":1,"y":1})),
        ("drop_item", json!({"slot":1,"x":-1,"y":0})),
        ("drop_gold", json!({"amount":1,"x":0,"y":80})),
        ("drop_gold", json!({"amount":0,"x":1,"y":1})),
        ("drop_gold", json!({"amount":100,"x":1,"y":1})),
        ("drop_gold", json!({"amount":1,"x":1})),
        ("give_item", json!({"slot":1,"target":4})),
        ("give_item", json!({"slot":1,"target":" " })),
        ("give_item", json!({"name":"missing","target":"Eidolon"})),
        ("give_item", json!({"slot":1,"target":1,"amount":1})),
        ("give_item", json!({"slot":1,"target":2,"quantity":4})),
        ("give_gold", json!({"amount":1,"target":0})),
        ("give_gold", json!({"amount":100,"target":"Eidolon"})),
        ("give_gold", json!({"amount":1,"target":"missing"})),
        ("give_gold", json!({"amount":1,"target":1,"x":1,"y":1})),
    ] {
        rejected(game_snapshot(), tool, args).await;
    }
    let mut me = game_snapshot();
    me.character.as_mut().unwrap().id = Some(1);
    rejected(me, "give_gold", json!({"amount":1,"target":1})).await;
    rejected(
        exchange_snapshot(),
        "give_item",
        json!({"slot":1,"target":1}),
    )
    .await;
}

#[tokio::test]
async fn ambiguous_names_require_an_explicit_slot_or_object_id() {
    let mut snapshot = game_snapshot();
    let items = snapshot
        .character
        .as_mut()
        .unwrap()
        .inventory
        .as_mut()
        .unwrap();
    let mut duplicate = items[0].clone();
    duplicate.slot = 2;
    items.push(duplicate);
    let ModelWorldObject::Creature { name, .. } = &mut snapshot.objects.as_mut().unwrap()[2] else {
        unreachable!()
    };
    *name = Some("EIDOLON".into());
    rejected(
        snapshot.clone(),
        "give_gold",
        json!({"amount":1,"target":"Eidolon"}),
    )
    .await;
    rejected(
        snapshot.clone(),
        "drop_item",
        json!({"name":"dark belt","x":1,"y":1}),
    )
    .await;
    routed(
        snapshot,
        "give_item",
        json!({"client":"42","slot":2,"target":3}),
        Some(SnapshotFreshness::Fresh),
        Some(CommandKind::GiveItem(ItemTransfer {
            slot: ItemSlot::new(2).unwrap(),
            quantity: 1,
            target: TransferTarget::Object(3.try_into().unwrap()),
        })),
    )
    .await;
}

#[tokio::test]
async fn refresh_rejects_reused_slots_reused_targets_and_map_changes() {
    let mut changed_item = game_snapshot();
    changed_item
        .character
        .as_mut()
        .unwrap()
        .inventory
        .as_mut()
        .unwrap()[0]
        .name = Some("Other".into());
    let mut changed_target = game_snapshot();
    if let ModelWorldObject::Creature { name, .. } =
        &mut changed_target.objects.as_mut().unwrap()[2]
    {
        *name = Some("Other".into());
    }
    let mut changed_map = game_snapshot();
    changed_map
        .character
        .as_mut()
        .unwrap()
        .location
        .as_mut()
        .unwrap()
        .id += 1;
    for (tool, args, current) in [
        (
            "give_item",
            json!({"client":"42","slot":1,"target":3}),
            changed_item,
        ),
        (
            "give_gold",
            json!({"client":"42","amount":1,"target":3}),
            changed_target,
        ),
        (
            "drop_gold",
            json!({"client":"42","amount":1,"x":1,"y":2}),
            changed_map,
        ),
    ] {
        let result = routed_with_snapshot(
            game_snapshot(),
            tool,
            args,
            Some((SnapshotFreshness::Fresh, current)),
            None,
        )
        .await;
        assert!(result["error"]["code"].is_string(), "{result}");
    }
}

fn item(id: u32, x: i32) -> ModelWorldObject {
    ModelWorldObject::Item {
        id,
        x,
        y: 20,
        sprite: 300,
        dye_color: 5,
        z_index: 0,
    }
}

#[tokio::test]
async fn ground_waits_filter_stacked_items_and_keep_individual_event_order() {
    let changes = || {
        batch(vec![
            StateUpdate::Object(ObjectUpdate::Appeared(item(4, 13))),
            StateUpdate::Object(ObjectUpdate::Appeared(item(5, 14))),
            StateUpdate::Object(ObjectUpdate::Appeared(item(6, 13))),
            StateUpdate::Object(ObjectUpdate::Disappeared(item(6, 13))),
        ])
    };
    for (condition, sequence) in [("ground_item_appeared", 5), ("ground_item_disappeared", 6)] {
        let args = json!({
            "client":"42","condition":condition,"x":13,"y":20,
            "sprite":300,"dye_color":5,"timeout_ms":500
        });
        let result = wait_during(args, vec![changes()]).await;
        assert_eq!(result["condition"], condition, "{result}");
        assert_eq!(result["object_id"], 6);
        assert_eq!(result["x"], 13);
        assert_eq!(result["y"], 20);
        assert_eq!(result["sprite"], 300);
        assert_eq!(result["dye_color"], 5);
        assert_eq!(result["z_index"], 0);
        assert_eq!(result["observation"]["event_sequence"], sequence);
    }
}

#[tokio::test]
async fn ground_waits_check_known_ids_and_snapshot_replacements() {
    let result = call(
        &enabled(state()),
        "wait_for",
        json!({"client":"42","condition":"ground_item_appeared","object_id":4,"timeout_ms":100}),
    )
    .await;
    assert_eq!(result["structuredContent"]["object_id"], 4);
    let mut added = game_snapshot();
    added.objects.as_mut().unwrap().push(item(9, 13));
    let result = wait_during(
        json!({"client":"42","condition":"ground_item_appeared","x":13,"y":20,"timeout_ms":500}),
        vec![replacement(added)],
    )
    .await;
    assert_eq!(result["object_id"], 9, "{result}");
    let mut removed = game_snapshot();
    removed.objects.as_mut().unwrap().retain(|o| o.id() != 4);
    let result = wait_during(
        json!({"client":"42","condition":"ground_item_disappeared","object_id":4,"timeout_ms":500}),
        vec![replacement(removed)],
    )
    .await;
    assert_eq!(result["object_id"], 4, "{result}");
}

fn pickup() -> StateUpdate {
    StateUpdate::Action(ActionUpdate::ItemPickedUp {
        destination_slot: 7,
        position: ModelTilePosition { x: 13, y: 20 },
    })
}

fn limit_message() -> StateUpdate {
    StateUpdate::Message(ModelClientMessage {
        kind: ModelMessageKind::System,
        sender_id: None,
        sender_type: None,
        sender: None,
        recipient: None,
        text: "Dark Belt, You can't have more than 3.".into(),
    })
}

#[tokio::test]
async fn pickup_failed_matches_only_correlated_feedback() {
    let args = json!({
        "client":"42","condition":"pickup_failed","x":13,"y":20,
        "name":"dark belt","timeout_ms":500
    });
    let result = wait_during(
        args,
        vec![batch(vec![limit_message(), pickup(), limit_message()])],
    )
    .await;
    assert_eq!(result["condition"], "pickup_failed", "{result}");
    assert_eq!(result["reason"], "carry_limit");
    assert_eq!(result["item_name"], "Dark Belt");
    assert_eq!(result["limit"], 3);
    assert_eq!(result["destination_slot"], 7);
    assert_eq!(result["x"], 13);
    assert_eq!(result["y"], 20);
    assert_eq!(result["observation"]["event_sequence"], 5);
}

#[tokio::test]
async fn wait_filters_reject_partial_tiles_and_invalid_selectors() {
    for args in [
        json!({"condition":"ground_item_appeared","x":1}),
        json!({"condition":"ground_item_disappeared","object_id":0}),
        json!({"condition":"ground_item_disappeared","x":100,"y":0}),
        json!({"condition":"ground_item_appeared","name":"Dark Belt"}),
        json!({"condition":"pickup_failed","y":20}),
        json!({"condition":"pickup_failed","name":"  "}),
    ] {
        rejected(game_snapshot(), "wait_for", args).await;
    }
}

#[tokio::test]
async fn a_player_offer_has_a_byte_quantity_but_a_ground_drop_does_not() {
    let mut snapshot = game_snapshot();
    snapshot
        .character
        .as_mut()
        .unwrap()
        .inventory
        .as_mut()
        .unwrap()[0]
        .quantity = 300;
    rejected(
        snapshot.clone(),
        "give_item",
        json!({"slot":1,"quantity":256,"target":1}),
    )
    .await;
    routed(
        snapshot,
        "drop_item",
        json!({"client":"42","slot":1,"quantity":256,"x":11,"y":22}),
        Some(SnapshotFreshness::Fresh),
        Some(CommandKind::DropItem(ItemTransfer {
            slot: ItemSlot::new(1).unwrap(),
            quantity: 256,
            target: TransferTarget::Tile(TilePosition { x: 11, y: 22 }),
        })),
    )
    .await;
}

#[tokio::test]
async fn map_changes_do_not_look_like_item_drops_or_pickups() {
    let mut changed = game_snapshot();
    changed
        .character
        .as_mut()
        .unwrap()
        .location
        .as_mut()
        .unwrap()
        .id += 1;
    changed.objects = Some(vec![item(9, 13)]);
    for condition in [
        "ground_item_disappeared",
        "ground_item_appeared",
        "pickup_failed",
    ] {
        let result = wait_during(
            json!({"client":"42","condition":condition,"x":13,"y":20,"timeout_ms":500}),
            vec![replacement(changed.clone())],
        )
        .await;
        assert_eq!(result["error"]["code"], "map_changed", "{result}");
    }
}

#[tokio::test]
async fn unknown_views_and_item_moves_do_not_confirm_removal() {
    let mut unknown = game_snapshot();
    unknown.objects = None;
    let mut empty = game_snapshot();
    empty.objects = Some(Vec::new());
    let result = wait_during(
        json!({"client":"42","condition":"ground_item_disappeared","timeout_ms":50}),
        vec![replacement(unknown), replacement(empty)],
    )
    .await;
    assert_eq!(result["error"]["code"], "wait_timeout", "{result}");
    let result = wait_during(
        json!({"client":"42","condition":"ground_item_disappeared","object_id":4,"timeout_ms":500}),
        vec![batch(vec![
            StateUpdate::Object(ObjectUpdate::Moved(item(4, 14))),
            StateUpdate::Object(ObjectUpdate::Disappeared(item(4, 14))),
        ])],
    )
    .await;
    assert_eq!(result["x"], 14, "{result}");
    assert_eq!(result["observation"]["event_sequence"], 4);
}

#[tokio::test]
async fn pickup_feedback_does_not_match_ambiguous_attempts_or_other_filters() {
    for (mut args, events) in [
        (json!({}), vec![pickup(), pickup(), limit_message()]),
        (json!({"x":14,"y":20}), vec![pickup(), limit_message()]),
        (json!({"name":"Belt"}), vec![pickup(), limit_message()]),
    ] {
        args["client"] = json!("42");
        args["condition"] = json!("pickup_failed");
        args["timeout_ms"] = json!(50);
        let result = wait_during(args, vec![batch(events)]).await;
        assert_eq!(result["error"]["code"], "wait_timeout", "{result}");
    }
}

#[tokio::test]
async fn ground_filters_ignore_other_objects_and_require_all_requested_fields() {
    let changed = || {
        batch(vec![StateUpdate::Object(ObjectUpdate::Appeared(item(
            6, 13,
        )))])
    };
    for mut args in [
        json!({"object_id":3}),
        json!({"object_id":6,"sprite":301}),
        json!({"x":13,"y":20,"dye_color":4}),
        json!({"x":13,"y":21}),
    ] {
        args["client"] = json!("42");
        args["condition"] = json!("ground_item_appeared");
        args["timeout_ms"] = json!(50);
        let result = wait_during(args, vec![changed()]).await;
        assert_eq!(result["error"]["code"], "wait_timeout", "{result}");
    }
}
