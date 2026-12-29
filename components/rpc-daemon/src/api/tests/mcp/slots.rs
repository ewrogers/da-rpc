use super::{
    observations::{batch, replacement, wait_during},
    *,
};
use darpc_model::{CollectionChange, InventoryUpdate};

#[tokio::test]
async fn layouts_list_each_usable_slot_once_in_order_without_requesting_a_refresh() {
    for (panel, capacity, occupied) in [
        (
            "inventory",
            59,
            json!([{"slot":1,"name":"Dark Belt","quantity":3}]),
        ),
        ("skills", 90, json!([{"slot":4,"name":"Assail"}])),
        (
            "spells",
            90,
            json!([
                {"slot":1,"name":"Mist"},{"slot":2,"name":"Ao Puinsein"},{"slot":7,"name":"Fas Spiorad"}
            ]),
        ),
    ] {
        let result = routed(
            game_snapshot(),
            "get_slot_layout",
            json!({"client":"silo","panel":panel}),
            None,
            None,
        )
        .await;
        assert_eq!(result["panel"], panel, "{result}");
        assert_eq!(result["capacity"], capacity);
        assert_eq!(result["occupied"], occupied);
        assert_eq!(result["observation"]["revision"], 3);
        let empty: Vec<_> = (1..=capacity)
            .filter(|slot| {
                !occupied
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|entry| entry["slot"] == *slot)
            })
            .collect();
        assert_eq!(result["empty"], json!(empty));
    }
}

#[tokio::test]
async fn all_three_swaps_route_the_checked_pair_once() {
    for (tool, source, destination, swap) in [
        (
            "swap_items",
            json!({"name":"Dark BELT"}),
            json!({"slot":59}),
            SlotSwap::Inventory {
                source: ItemSlot::new(1).unwrap(),
                destination: ItemSlot::new(59).unwrap(),
            },
        ),
        (
            "swap_skills",
            json!({"slot":4}),
            json!({"slot":90}),
            SlotSwap::Skillbook {
                source: SkillSlot::new(4).unwrap(),
                destination: SkillSlot::new(90).unwrap(),
            },
        ),
        (
            "swap_spells",
            json!({"slot":7}),
            json!({"name":"miST"}),
            SlotSwap::Spellbook {
                source: SpellSlot::new(7).unwrap(),
                destination: SpellSlot::new(1).unwrap(),
            },
        ),
    ] {
        routed(
            game_snapshot(),
            tool,
            json!({"client":"42","source":source,"destination":destination}),
            Some(SnapshotFreshness::Fresh),
            Some(CommandKind::SwapSlots(swap)),
        )
        .await;
    }
}

#[tokio::test]
async fn slot_waits_read_current_state_and_observe_removal() {
    let app = enabled(state());
    let found = call(
        &app,
        "wait_for",
        json!({
            "client":"42","condition":"slot_contains","panel":"spells",
            "slot":7,"name":"fas SPIORAD","timeout_ms":100
        }),
    )
    .await;
    assert_eq!(found["structuredContent"]["name"], "Fas Spiorad", "{found}");
    let empty = call(
        &app,
        "wait_for",
        json!({"client":"42","condition":"slot_empty","panel":"skills","slot":90,"timeout_ms":100}),
    )
    .await;
    assert_eq!(empty["structuredContent"]["slot"], 90, "{empty}");
    let before = game_snapshot().character.unwrap().inventory.unwrap().pop();
    let change = StateUpdate::Inventory(InventoryUpdate {
        batch_index: 0,
        batch_count: 1,
        change: CollectionChange::Removed,
        slot: 1,
        before,
        after: None,
    });
    let data = wait_during(
        json!({"client":"42","condition":"slot_changed","panel":"inventory",
            "slot":1,"timeout_ms":500}),
        vec![batch(vec![change])],
    )
    .await;
    assert_eq!(data["previous"]["name"], "Dark Belt", "{data}");
    assert_eq!(data.get("current"), Some(&Value::Null));
    assert_eq!(data["observation"]["event_sequence"], 3);
}

#[tokio::test]
async fn cooldown_changes_do_not_move_a_skill() {
    let mut cooldown = game_snapshot();
    cooldown.revision = 4;
    cooldown
        .character
        .as_mut()
        .unwrap()
        .skillbook
        .as_mut()
        .unwrap()[0]
        .cooldown
        .remaining_ms = Some(12);
    let mut moved = cooldown.clone();
    moved.revision = 5;
    moved
        .character
        .as_mut()
        .unwrap()
        .skillbook
        .as_mut()
        .unwrap()[0]
        .slot = 7;
    let data = wait_during(
        json!({"client":"42","condition":"slot_changed","panel":"skills",
            "slot":4,"timeout_ms":500}),
        vec![replacement(cooldown), replacement(moved)],
    )
    .await;
    assert_eq!(data["previous"]["name"], "Assail", "{data}");
    assert_eq!(data["observation"]["revision"], 5);
}

#[tokio::test]
async fn unavailable_panels_and_unnamed_occupants_never_look_empty() {
    let mut unknown = game_snapshot();
    unknown.character.as_mut().unwrap().inventory = None;
    let mut unnamed = game_snapshot();
    let items = unnamed
        .character
        .as_mut()
        .unwrap()
        .inventory
        .as_mut()
        .unwrap();
    items[0].name = None;
    let query = json!({"client":"42"});
    let layout = call(
        &enabled(state_with_snapshot(unnamed.clone())),
        "get_slot_layout",
        query.clone(),
    )
    .await;
    assert_eq!(layout["structuredContent"]["panel"], "inventory");
    assert_eq!(
        layout["structuredContent"]["occupied"],
        json!([{"slot":1,"name":null,"quantity":3}])
    );
    let unavailable = call(
        &enabled(state_with_snapshot(unknown.clone())),
        "get_slot_layout",
        query,
    )
    .await;
    assert_eq!(unavailable["isError"], true);
    for snapshot in [unknown.clone(), unnamed] {
        let result = call(
            &enabled(state_with_snapshot(snapshot)), "wait_for",
            json!({"client":"42","condition":"slot_empty","panel":"inventory","slot":1,"timeout_ms":20}),
        ).await;
        assert_eq!(result["structuredContent"]["error"]["code"], "wait_timeout");
    }
    let mut cleared = game_snapshot();
    cleared.character.as_mut().unwrap().inventory = Some(vec![]);
    let result = wait_during(
        json!({"client":"42","condition":"slot_changed","panel":"inventory","slot":1,"timeout_ms":50}),
        vec![replacement(unknown),replacement(cleared)],
    ).await;
    assert_eq!(result["error"]["code"], "wait_timeout", "{result}");
}

#[tokio::test]
async fn malformed_or_unresolvable_swaps_never_reach_the_client() {
    for (tool, args) in [
        (
            "swap_items",
            json!({"source":{"slot":0},"destination":{"slot":1}}),
        ),
        (
            "swap_items",
            json!({"source":{"slot":1},"destination":{"slot":60}}),
        ),
        (
            "swap_items",
            json!({"source":{"slot":1},"destination":{"name":"dark belt"}}),
        ),
        (
            "swap_items",
            json!({"source":{"slot":2},"destination":{"slot":1}}),
        ),
        (
            "swap_items",
            json!({"source":{"slot":1,"name":"Dark Belt"},"destination":{"slot":2}}),
        ),
        (
            "swap_skills",
            json!({"source":{"slot":4},"destination":{"slot":91}}),
        ),
        (
            "swap_skills",
            json!({"source":{"name":"  "},"destination":{"slot":9}}),
        ),
        (
            "swap_skills",
            json!({"source":{"slot":4},"destination":{"slot":5},"panel":"spells"}),
        ),
        (
            "swap_spells",
            json!({"source":{"name":"Mist"},"destination":{"name":"Missing"}}),
        ),
        (
            "swap_spells",
            json!({"source":{"name":"Mist"},"destination":{}}),
        ),
        (
            "swap_spells",
            json!({"source":{"slot":1},"destination":{"slot":2,"name":"Mist"}}),
        ),
        ("get_slot_layout", json!({"panel":"equipment"})),
    ] {
        rejected(game_snapshot(), tool, args).await;
    }
    let mut duplicate = game_snapshot();
    let spells = duplicate
        .character
        .as_mut()
        .unwrap()
        .spellbook
        .as_mut()
        .unwrap();
    spells[0].name = Some("mIsT".into());
    for args in [
        json!({"source":{"name":"Mist"},"destination":{"slot":2}}),
        json!({"source":{"slot":2},"destination":{"name":"Mist"}}),
    ] {
        rejected(duplicate.clone(), "swap_spells", args).await;
    }
}

#[tokio::test]
async fn swaps_recheck_both_slots_and_the_character_before_submitting() {
    for change in [
        "source",
        "destination",
        "character",
        "name",
        "world",
        "ambiguous",
    ] {
        let mut snapshot = game_snapshot();
        let character = snapshot.character.as_mut().unwrap();
        let items = character.inventory.as_mut().unwrap();
        match change {
            "source" => items[0].quantity -= 1,
            "destination" | "ambiguous" => {
                let mut extra = items[0].clone();
                extra.slot = if change == "destination" { 2 } else { 3 };
                items.push(extra);
            }
            "character" => character.id = Some(83),
            "name" => character.name = Some("Another".into()),
            "world" => snapshot.world_generation += 1,
            _ => unreachable!(),
        }
        let result = routed_with_snapshot(
            game_snapshot(),
            "swap_items",
            json!({"client":"42","source":{"name":"dark belt"},"destination":{"slot":2}}),
            Some((SnapshotFreshness::Fresh, snapshot)),
            None,
        )
        .await;
        assert!(result["error"]["code"].is_string(), "{change}: {result}");
    }
}

#[tokio::test]
async fn slot_wait_filters_enforce_the_selected_panel_and_required_name() {
    for args in [
        json!({"condition":"slot_empty","panel":"inventory","slot":60}),
        json!({"condition":"slot_empty","panel":"skills","slot":91}),
        json!({"condition":"slot_changed","panel":"spells","slot":0}),
        json!({"condition":"slot_changed","panel":"inventory","slot":1,"name":"Dark Belt"}),
        json!({"condition":"slot_empty","slot":1}),
        json!({"condition":"slot_contains","panel":"skills","slot":4}),
        json!({"condition":"slot_contains","panel":"spells","slot":1,"name":" "}),
        json!({"condition":"slot_contains","panel":"inventory","slot":1,"name":"x".repeat(129)}),
    ] {
        rejected(game_snapshot(), "wait_for", args).await;
    }
}

#[tokio::test]
async fn quantity_changes_count_but_durability_and_other_slots_do_not() {
    let mut wear = game_snapshot();
    wear.revision += 1;
    let items = wear.character.as_mut().unwrap().inventory.as_mut().unwrap();
    items[0].durability -= 1;
    let mut extra = items[0].clone();
    extra.slot = 2;
    items.push(extra);
    let mut used = wear.clone();
    used.revision += 1;
    used.character.as_mut().unwrap().inventory.as_mut().unwrap()[0].quantity -= 1;
    let result = wait_during(
        json!({"client":"42","condition":"slot_changed","panel":"inventory",
            "slot":1,"timeout_ms":500}),
        vec![replacement(wear), replacement(used)],
    )
    .await;
    assert_eq!(result["previous"]["quantity"], 3, "{result}");
    assert_eq!(result["current"]["quantity"], 2);
    assert_eq!(result["observation"]["revision"], 5);
}

#[tokio::test]
async fn spell_move_waits_observe_the_committed_batch() {
    use darpc_model::SpellbookUpdate;
    let original = game_snapshot()
        .character
        .unwrap()
        .spellbook
        .unwrap()
        .remove(0);
    let mut moved = original.clone();
    moved.slot = 90;
    let updates = vec![
        StateUpdate::Spellbook(SpellbookUpdate {
            batch_index: 0,
            batch_count: 2,
            change: CollectionChange::Removed,
            slot: 7,
            before: Some(original),
            after: None,
        }),
        StateUpdate::Spellbook(SpellbookUpdate {
            batch_index: 1,
            batch_count: 2,
            change: CollectionChange::Added,
            slot: 90,
            before: None,
            after: Some(moved),
        }),
    ];
    for mut args in [
        json!({"condition":"slot_empty","slot":7}),
        json!({"condition":"slot_contains","slot":90,"name":"fas spiorad"}),
        json!({"condition":"slot_changed","slot":90}),
    ] {
        args["client"] = json!("42");
        args["panel"] = json!("spells");
        args["timeout_ms"] = json!(500);
        let result = wait_during(args.clone(), vec![batch(updates.clone())]).await;
        assert_eq!(result["condition"], args["condition"], "{result}");
        assert_eq!(result["observation"]["event_sequence"], 4);
        if args["condition"] == "slot_changed" {
            assert_eq!(result.get("previous"), Some(&Value::Null));
            assert_eq!(result["current"]["name"], "Fas Spiorad");
        }
    }
}
