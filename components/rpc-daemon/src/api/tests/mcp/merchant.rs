use super::{
    observations::{batch, replacement, wait_during},
    *,
};
use darpc_model::{CollectionChange, InventoryUpdate};

#[tokio::test]
async fn named_requests_send_one_exact_phrase_even_without_a_matching_inventory_entry() {
    for (tool, args, phrase) in [
        (
            "deposit_item",
            json!({"name":" A's  Belt "}),
            "I will deposit  A's  Belt ",
        ),
        (
            "withdraw_item",
            json!({"name":"A's  Belt"}),
            "give my A's  Belt back",
        ),
        ("sell_item", json!({"name":"Rum"}), "buy my Rum"),
        (
            "sell_item",
            json!({"name":"Rum","all":true}),
            "buy my all Rum",
        ),
        (
            "repair_item",
            json!({"name":"Dark Belt"}),
            "repair Dark Belt",
        ),
        ("repair_item", json!({"all":true}), "repair all"),
    ] {
        let mut args = args;
        args["client"] = json!("silo");
        routed(
            game_snapshot(),
            tool,
            args,
            None,
            Some(CommandKind::Chant(ChantText::new(phrase).unwrap())),
        )
        .await;
    }
}

#[tokio::test]
async fn invalid_names_and_implicit_bulk_actions_never_reach_the_client() {
    for (tool, args) in [
        ("sell_item", json!({"name":"all Rum"})),
        ("sell_item", json!({"name":"  ALL  Rum","all":false})),
        ("sell_item", json!({"all":true})),
        ("sell_item", json!({"name":"Rum","quantity":2})),
        ("withdraw_item", json!({"name":"Rum","all":true})),
        ("withdraw_item", json!({"name":"a".repeat(243)})),
        ("deposit_item", json!({"name":" \t "})),
        ("deposit_item", json!({"name":"Rum\nrepair all"})),
        ("deposit_item", json!({"name":"\u{00e9}"})),
        ("repair_item", json!({})),
        ("repair_item", json!({"all":false})),
        ("repair_item", json!({"name":"all"})),
        ("repair_item", json!({"name":"  ALL  ","all":false})),
        ("repair_item", json!({"name":"Dark Belt","all":true})),
        ("repair_item", json!({"name":null,"all":true})),
    ] {
        rejected(game_snapshot(), tool, args).await;
    }
}

#[tokio::test]
async fn item_waits_reject_invalid_or_conflicting_filters() {
    for args in [
        json!({"condition":"item_quantity_increased"}),
        json!({"condition":"item_quantity_increased","slot":0}),
        json!({"condition":"item_quantity_decreased","slot":60}),
        json!({"condition":"item_quantity_decreased","slot":1,"name":"Rum"}),
        json!({"condition":"item_quantity_increased","slot":1,"from":4294967296u64}),
        json!({"condition":"item_quantity_increased","name":"Rum","from":u64::MAX}),
        json!({"condition":"item_quantity_decreased","name":" ","from":1}),
        json!({"condition":"item_quantity_decreased","name":"Rum","quantity":2}),
        json!({"condition":"durability_full"}),
        json!({"condition":"durability_full","slot":1,"equipment_slot":"armor"}),
        json!({"condition":"durability_full","name":"Rum","slot":1}),
        json!({"condition":"durability_increased","slot":60}),
        json!({"condition":"durability_increased","name":" "}),
        json!({"condition":"durability_increased","equipment_slot":"unknown"}),
    ] {
        rejected(game_snapshot(), "wait_for", args).await;
    }
}

#[tokio::test]
async fn known_pre_action_counts_match_immediately_and_report_signed_totals() {
    let mut snapshot = game_snapshot();
    let items = snapshot
        .character
        .as_mut()
        .unwrap()
        .inventory
        .as_mut()
        .unwrap();
    let mut other = items[0].clone();
    other.slot = 59;
    other.quantity = u32::MAX;
    items.push(other);
    let app = enabled(state_with_snapshot(snapshot));
    for (args, quantity, delta) in [
        (
            json!({"condition":"item_quantity_increased","name":"dARK BeLT","from":3}),
            4294967298u64,
            4294967295i64,
        ),
        (
            json!({"condition":"item_quantity_decreased","slot":1,"from":5}),
            3,
            -2,
        ),
        (
            json!({"condition":"item_quantity_decreased","name":"Rum","from":1}),
            0,
            -1,
        ),
    ] {
        let mut args = args;
        args["client"] = json!("42");
        args["timeout_ms"] = json!(100);
        let data = call(&app, "wait_for", args.clone()).await;
        let result = &data["structuredContent"];
        assert_eq!(result["condition"], args["condition"], "{result}");
        assert_eq!(result["previous_quantity"], args["from"]);
        assert_eq!(result["quantity"], quantity);
        assert_eq!(result["delta"], delta);
    }
}

#[tokio::test]
async fn quantity_changes_observe_complete_batches_and_only_the_requested_direction() {
    let original = game_snapshot()
        .character
        .unwrap()
        .inventory
        .unwrap()
        .remove(0);
    let mut first = original.clone();
    first.quantity = 1;
    let mut second = original.clone();
    second.slot = 2;
    second.quantity = 2;
    let split = vec![
        StateUpdate::Inventory(InventoryUpdate {
            batch_index: 0,
            batch_count: 2,
            change: CollectionChange::Changed,
            slot: 1,
            before: Some(original),
            after: Some(first),
        }),
        StateUpdate::Inventory(InventoryUpdate {
            batch_index: 1,
            batch_count: 2,
            change: CollectionChange::Added,
            slot: 2,
            before: None,
            after: Some(second),
        }),
    ];
    for (condition, intermediate, final_count) in [
        ("item_quantity_decreased", 4, 0),
        ("item_quantity_increased", 2, 5),
    ] {
        let counts = |revision, quantity| {
            let mut snapshot = game_snapshot();
            snapshot.revision = revision;
            snapshot.event_sequence = 4;
            let items = snapshot
                .character
                .as_mut()
                .unwrap()
                .inventory
                .as_mut()
                .unwrap();
            if quantity == 0 {
                items.clear();
            } else {
                items[0].quantity = quantity;
            }
            replacement(snapshot)
        };
        let result = wait_during(
            json!({"client":"42","condition":condition,"name":"Dark Belt","timeout_ms":500}),
            vec![
                batch(split.clone()),
                counts(6, intermediate),
                counts(7, final_count),
            ],
        )
        .await;
        assert_eq!(result["observation"]["revision"], 7, "{result}");
        assert_eq!(result["previous_quantity"], intermediate);
        assert_eq!(result["quantity"], final_count);
    }
}

#[tokio::test]
async fn durability_increase_requires_the_same_item_in_the_same_slot() {
    let mut worn = game_snapshot();
    worn.revision = 4;
    worn.character.as_mut().unwrap().equipment.as_mut().unwrap()[0].durability -= 1;
    let mut swapped = worn.clone();
    swapped.revision += 1;
    let gear = &mut swapped
        .character
        .as_mut()
        .unwrap()
        .equipment
        .as_mut()
        .unwrap()[0];
    gear.durability = 950;
    gear.dye_color += 1;
    let mut repaired = swapped.clone();
    repaired.revision += 1;
    repaired
        .character
        .as_mut()
        .unwrap()
        .equipment
        .as_mut()
        .unwrap()[0]
        .durability = 1000;
    let result = wait_during(
        json!({"client":"42","condition":"durability_increased","equipment_slot":"armor","timeout_ms":500}),
        vec![replacement(worn),replacement(swapped),replacement(repaired)],
    ).await;
    assert_eq!(result["condition"], "durability_increased", "{result}");
    assert_eq!(result["name"], "Hy-Brasyl Armor");
    assert_eq!(result["equipment_slot"], "armor");
    assert_eq!(result["previous_durability"], 950);
    assert_eq!(result["durability"], 1000);
    assert_eq!(result["max_durability"], 1000);
    assert_eq!(result["delta"], 50);
    assert_eq!(result["observation"]["revision"], 6);
}

#[tokio::test]
async fn full_can_match_immediately_and_increases_can_be_partial() {
    let mut partial = game_snapshot();
    partial.revision = 4;
    partial
        .character
        .as_mut()
        .unwrap()
        .inventory
        .as_mut()
        .unwrap()[0]
        .durability = 45;
    let result = wait_during(
        json!({"client":"42","condition":"durability_increased","name":"dark BELT","timeout_ms":500}),
        vec![replacement(partial.clone())],
    ).await;
    assert_eq!(result["slot"], 1, "{result}");
    assert_eq!(result["durability"], 45);
    assert_eq!(result["delta"], 4);
    let mut full = partial.clone();
    full.revision = 5;
    full.character.as_mut().unwrap().inventory.as_mut().unwrap()[0].durability = 50;
    let args = json!({"client":"42","condition":"durability_full","slot":1,"timeout_ms":500});
    let result = wait_during(
        args.clone(),
        vec![replacement(partial), replacement(full.clone())],
    )
    .await;
    assert_eq!(result["observation"]["revision"], 5, "{result}");
    let result = call(&enabled(state_with_snapshot(full)), "wait_for", args).await;
    assert_eq!(result["structuredContent"]["slot"], 1, "{result}");
    assert_eq!(result["structuredContent"]["durability"], 50);
    assert_eq!(result["structuredContent"]["max_durability"], 50);
}

#[tokio::test]
async fn ambiguous_names_do_not_select_the_first_item_and_zero_is_never_full() {
    let mut snapshot = game_snapshot();
    let character = snapshot.character.as_mut().unwrap();
    let item = &mut character.inventory.as_mut().unwrap()[0];
    item.name = Some("hy-brasyl armor".into());
    item.durability = 0;
    item.max_durability = 0;
    let app = enabled(state_with_snapshot(snapshot));
    for condition in ["durability_full", "durability_increased"] {
        let data = call(
            &app,
            "wait_for",
            json!({"client":"42","condition":condition,"name":"Hy-Brasyl Armor","timeout_ms":50}),
        )
        .await;
        assert_eq!(
            data["structuredContent"]["error"]["code"], "ambiguous_item_name",
            "{data}"
        );
    }
    let data = call(
        &app,
        "wait_for",
        json!({"client":"42","condition":"durability_full","slot":1,"timeout_ms":30}),
    )
    .await;
    assert_eq!(
        data["structuredContent"]["error"]["code"], "wait_timeout",
        "{data}"
    );
}

#[tokio::test]
async fn missing_observations_and_new_characters_cannot_create_a_change() {
    for reason in ["unknown", "unnamed", "world", "character"] {
        let mut before = game_snapshot();
        before.revision = 4;
        let mut after = game_snapshot();
        after.revision = 5;
        let item = &mut after
            .character
            .as_mut()
            .unwrap()
            .inventory
            .as_mut()
            .unwrap()[0];
        item.durability += 1;
        item.quantity -= 1;
        match reason {
            "unknown" => before.character.as_mut().unwrap().inventory = None,
            "unnamed" => {
                before
                    .character
                    .as_mut()
                    .unwrap()
                    .inventory
                    .as_mut()
                    .unwrap()[0]
                    .name = None
            }
            "world" => after.world_generation += 1,
            "character" => after.character.as_mut().unwrap().id = Some(83),
            _ => unreachable!(),
        }
        for condition in ["item_quantity_decreased", "durability_increased"] {
            let result = wait_during(
                json!({"client":"42","condition":condition,"name":"Dark Belt","timeout_ms":50}),
                vec![replacement(before.clone()), replacement(after.clone())],
            )
            .await;
            assert_eq!(
                result["error"]["code"], "wait_timeout",
                "{condition} {reason} {result}"
            );
        }
    }
}
