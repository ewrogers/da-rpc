use super::*;
use darpc_model::{DialogInput, DialogSlot};

const SALE: &str = "I'll give you 250 coins for that. Fair enough?";
const REPAIR: &str = "I'll need 45 gold coins to fix that.  Ok?";

fn row(index: u16, slot: u8) -> DialogSlot {
    DialogSlot {
        index,
        slot,
        value: None,
        name: None,
        sprite: None,
        color: None,
    }
}

fn picker(service: &str) -> (ApiState, Registry) {
    service_page(service, ModelDialogInteraction::Inventory(vec![row(6, 1)]))
}

fn quote_page(state: &ApiState, registry: &mut Registry, text: &str) -> ModelDialogState {
    let mut page = select_item(state, registry, 6, 1);
    page.content = Some(text.into());
    page.interaction = ModelDialogInteraction::Choices(vec![
        ModelDialogChoice {
            index: 2,
            text: "No".into(),
        },
        ModelDialogChoice {
            index: 7,
            text: "Yes".into(),
        },
    ]);
    page
}

fn quoted(service: &str, text: &str) -> (ApiState, Registry) {
    let (state, mut registry) = picker(service);
    let page = quote_page(&state, &mut registry, text);
    commit_update(
        &state,
        &mut registry,
        StateUpdate::Dialog(DialogUpdate::Changed(page)),
    );
    (state, registry)
}

async fn selected(state: ApiState, tool: &str, args: Value, index: u16) {
    let fresh = current(&state);
    let revision = fresh.dialog.as_ref().unwrap().revision;
    routed_with_state(
        state,
        tool,
        args,
        Some((SnapshotFreshness::Fresh, fresh)),
        Some(CommandKind::Dialog(DialogCommand {
            revision,
            action: DialogAction::Select { index, quantity: 1 },
        })),
    )
    .await;
}

async fn denied(state: &ApiState, tool: &str, args: Value, code: &str) {
    let response = routed_with_state(state.clone(), tool, args, None, None).await;
    assert_eq!(response["error"]["code"], code, "{response}");
}

#[tokio::test]
async fn opens_only_the_named_service_and_waits_for_its_corresponding_page() {
    for (label, service) in [
        ("Buy", "buy"),
        ("Sell", "sell"),
        ("Fix Item", "fix_item"),
        ("Deposit Item", "deposit_item"),
        ("Withdraw Item", "withdraw_item"),
        ("Deposit Money", "deposit_money"),
        ("Withdraw Money", "withdraw_money"),
    ] {
        let initial = state_with_snapshot(menu(label));
        selected(
            initial,
            "open_merchant_service",
            json!({"client":"42","revision":7,"service":service,"npc":"innKEEPER"}),
            4,
        )
        .await;
        let interaction = match service {
            "buy" | "withdraw_item" => ModelDialogInteraction::Items(vec![]),
            "deposit_money" | "withdraw_money" => ModelDialogInteraction::Input(DialogInput {
                prolog: None,
                maximum_bytes: 9,
                epilog: None,
            }),
            _ => ModelDialogInteraction::Inventory(vec![row(6, 1)]),
        };
        let (state, _) = service_page(label, interaction);
        let data = routed_with_state(state, "wait_for",
            json!({"client":"42","condition":"merchant_service_ready","service":service,"npc":3,"timeout_ms":100}),None,None).await;
        assert_eq!(data["service"], service, "{data}");
        assert_eq!(data["dialog_revision"], 9);
        assert_eq!(data["npc"], "Innkeeper");
    }
}

#[tokio::test]
async fn open_service_rejects_bulk_actions_wrong_npc_stale_and_ambiguous_menus() {
    let tool = "open_merchant_service";
    let args = json!({"client":"42","revision":7,"service":"fix_item"});
    denied(
        &state_with_snapshot(menu("Fix All Items")),
        tool,
        args.clone(),
        "service_unavailable",
    )
    .await;
    let mut duplicate = menu("Fix Item");
    if let ModelDialogInteraction::Choices(rows) =
        &mut duplicate.dialog.as_mut().unwrap().interaction
    {
        rows.push(ModelDialogChoice {
            index: 9,
            text: "Fix Item".into(),
        });
    }
    denied(
        &state_with_snapshot(duplicate),
        tool,
        args,
        "ambiguous_service",
    )
    .await;
    let state = state_with_snapshot(menu("Sell"));
    for (args, code) in [
        (
            json!({"client":"42","revision":7,"service":"sell","npc":22}),
            "wrong_merchant",
        ),
        (
            json!({"client":"42","revision":6,"service":"sell"}),
            "stale_dialog",
        ),
        (
            json!({"client":"42","revision":7,"service":"sell","npc":" "}),
            "invalid_merchant_request",
        ),
    ] {
        denied(&state, tool, args, code).await;
    }
    rejected(
        menu("Fix All Items"),
        tool,
        json!({"service":"fix_all_items","revision":7}),
    )
    .await;
}

#[tokio::test]
async fn quote_request_maps_an_offered_slot_or_name_to_the_original_row() {
    selected(
        picker("Sell").0,
        "request_item_quote",
        json!({"client":"42","revision":9,"slot":1}),
        6,
    )
    .await;
    selected(
        picker("Fix Item").0,
        "request_item_quote",
        json!({"client":"42","revision":9,"name":"dark BELT"}),
        6,
    )
    .await;
    let args = json!({"client":"42","revision":9,"slot":1});
    denied(
        &picker("Deposit Item").0,
        "request_item_quote",
        args.clone(),
        "wrong_merchant_page",
    )
    .await;
    let (picker, _) = picker("Sell");
    denied(
        &state_with_snapshot(current(&picker)),
        "request_item_quote",
        args.clone(),
        "wrong_merchant_page",
    )
    .await;
    denied(
        &picker,
        "request_item_quote",
        json!({"client":"42","revision":9,"name":"Belt"}),
        "item_not_offered",
    )
    .await;
    let mut fresh = current(&picker);
    fresh
        .character
        .as_mut()
        .unwrap()
        .inventory
        .as_mut()
        .unwrap()[0]
        .name = Some("Other".into());
    let result = routed_with_state(
        picker,
        "request_item_quote",
        args,
        Some((SnapshotFreshness::Fresh, fresh)),
        None,
    )
    .await;
    assert_eq!(result["error"]["code"], "stale_item");
    for extra in [
        json!({"slot":1,"name":"Dark Belt"}),
        json!({"slot":0}),
        json!({"slot":60}),
        json!({"name":" "}),
        json!({"name":"Dark Belt","max_price":2}),
    ] {
        let mut input = extra;
        input["revision"] = json!(9);
        rejected(game_snapshot(), "request_item_quote", input).await;
    }
}

#[tokio::test]
async fn duplicate_offered_names_need_a_slot() {
    let (state, mut registry) = service_page(
        "Sell",
        ModelDialogInteraction::Inventory(vec![row(6, 1), row(8, 9)]),
    );
    let mut snapshot = current(&state);
    let inventory = snapshot
        .character
        .as_mut()
        .unwrap()
        .inventory
        .as_mut()
        .unwrap();
    let mut other = inventory[0].clone();
    other.slot = 9;
    inventory.push(other);
    snapshot.revision += 1;
    commit_change(&state, &mut registry, replacement(snapshot));
    denied(
        &state,
        "request_item_quote",
        json!({"client":"42","revision":9,"name":"Dark Belt"}),
        "ambiguous_item",
    )
    .await;
    selected(
        state,
        "request_item_quote",
        json!({"client":"42","revision":9,"slot":9}),
        8,
    )
    .await;
}

#[tokio::test]
async fn sale_and_repair_quotes_share_the_verified_item_and_use_the_actual_answer_indexes() {
    for (service, prompt, get, condition, limit, amount) in [
        (
            "Sell",
            SALE,
            "get_sell_quote",
            "sell_quote_ready",
            "min_price",
            250,
        ),
        (
            "Fix Item",
            REPAIR,
            "get_repair_quote",
            "repair_quote_ready",
            "max_price",
            45,
        ),
    ] {
        let (state, mut registry) = picker(service);
        let app = enabled(state.clone());
        let args = json!({"client":"42","condition":condition,"npc":"InnKeeper","timeout_ms":800});
        let (reply, ()) = tokio::join!(call(&app, "wait_for", args), async {
            observations::subscribed(&state, 1).await;
            let page = quote_page(&state, &mut registry, prompt);
            commit_update(
                &state,
                &mut registry,
                StateUpdate::Dialog(DialogUpdate::Changed(page)),
            );
        });
        let waited = &reply["structuredContent"];
        assert_eq!(waited["condition"], condition, "{reply}");
        assert_eq!(waited["dialog_revision"], 11);
        let read = routed_with_state(state.clone(), get, json!({"client":"42"}), None, None).await;
        assert_eq!(read["revision"], 11, "{read}");
        assert_eq!(read["item"]["slot"], 1);
        assert_eq!(read["item"]["name"], "Dark Belt");
        assert_eq!(read["item"], waited["item"]);
        let field = if service == "Sell" { "price" } else { "cost" };
        assert_eq!(read[field], amount);
        assert_eq!(waited[field], amount);
        let mut answer = json!({"client":"42","revision":11,"action":"accept"});
        answer[limit] = json!(amount);
        selected(state.clone(), "respond_to_quote", answer, 7).await;
        selected(
            state.clone(),
            "respond_to_quote",
            json!({"client":"42","revision":11,"action":"decline"}),
            2,
        )
        .await;
        // Merchants can return directly to the picker after an answer.
        let mut next = select_item(&state, &mut registry, 2, 1);
        next.interaction = ModelDialogInteraction::Inventory(vec![row(13, 1)]);
        commit_update(
            &state,
            &mut registry,
            StateUpdate::Dialog(DialogUpdate::Changed(next)),
        );
        selected(
            state,
            "request_item_quote",
            json!({"client":"42","revision":13,"slot":1}),
            13,
        )
        .await;
    }
}

#[tokio::test]
async fn answer_refuses_wrong_direction_limits_changed_revisions_and_unaffordable_repairs() {
    let (sell, _) = quoted("Sell", SALE);
    let (repair, _) = quoted("Fix Item", REPAIR);
    let (expensive, _) = quoted("Fix Item", "I'll need 100 gold coins to fix that. Ok?");
    for (state, args, code) in [
        (&sell, json!({"min_price":251}), "price_too_low"),
        (&repair, json!({"max_price":44}), "price_exceeded"),
        (&expensive, json!({}), "insufficient_gold"),
        (&sell, json!({"max_price":999}), "invalid_merchant_request"),
        (&repair, json!({"min_price":1}), "invalid_merchant_request"),
        (
            &sell,
            json!({"action":"decline","min_price":1}),
            "invalid_merchant_request",
        ),
        (&sell, json!({"revision":9}), "stale_dialog"),
    ] {
        let mut input = json!({"client":"42","revision":11,"action":"accept"});
        input
            .as_object_mut()
            .unwrap()
            .extend(args.as_object().unwrap().clone());
        denied(state, "respond_to_quote", input, code).await;
    }
    for limit in ["min_price", "max_price"] {
        let mut args = json!({"revision":11,"action":"accept"});
        args[limit] = Value::Null;
        rejected(game_snapshot(), "respond_to_quote", args).await;
    }
}

#[tokio::test]
async fn a_quote_without_the_original_item_can_be_read_or_declined_but_never_accepted() {
    let (state, mut registry) = quoted("Sell", SALE);
    let detached = state_with_snapshot(current(&state));
    let mut changed = current(&state);
    changed.revision += 1;
    changed
        .character
        .as_mut()
        .unwrap()
        .inventory
        .as_mut()
        .unwrap()[0]
        .quantity += 1;
    commit_change(&state, &mut registry, replacement(changed));
    for unverified in [state, detached, quoted("Fix Item", SALE).0] {
        let data = routed_with_state(
            unverified.clone(),
            "get_sell_quote",
            json!({"client":"42"}),
            None,
            None,
        )
        .await;
        assert_eq!(data["price"], 250);
        assert!(data["item"].is_null());
        denied(
            &unverified,
            "respond_to_quote",
            json!({"client":"42","revision":11,"action":"accept"}),
            "unverified_quote",
        )
        .await;
        selected(
            unverified,
            "respond_to_quote",
            json!({"client":"42","revision":11,"action":"decline"}),
            2,
        )
        .await;
    }
}

#[tokio::test]
async fn fresh_quote_check_catches_replacements_changed_prices_and_spent_gold() {
    let (state, _) = quoted("Fix Item", REPAIR);
    let mut item = current(&state);
    item.character.as_mut().unwrap().inventory.as_mut().unwrap()[0].durability -= 1;
    let mut changed = current(&state);
    changed.dialog.as_mut().unwrap().content =
        Some("I'll need 80 gold coins to fix that. Ok?".into());
    let mut poor = current(&state);
    poor.character.as_mut().unwrap().gold = 30;
    let mut other = current(&state);
    other.character.as_mut().unwrap().id = Some(999);
    for (fresh, code) in [
        (item, "stale_item"),
        (changed, "stale_dialog"),
        (poor, "insufficient_gold"),
        (other, "stale_dialog"),
    ] {
        let reply = routed_with_state(
            state.clone(),
            "respond_to_quote",
            json!({"client":"42","revision":11,"action":"accept"}),
            Some((SnapshotFreshness::Fresh, fresh)),
            None,
        )
        .await;
        assert_eq!(reply["error"]["code"], code, "{reply}");
    }
}

#[tokio::test]
async fn shop_wait_checks_live_service_stock_and_unit_price_after_refresh() {
    let (shop, mut registry) = catalog(
        "Buy",
        vec![
            item(0, "Tea", Some(50), None),
            item(1, "Tea", None, Some(3)),
            item(2, "Tea", Some(1), Some(0)),
            item(3, "Green Tea", Some(4), None),
        ],
    );
    let app = enabled(shop.clone());
    let args = json!({"client":"42","condition":"shop_item_available","name":"TEA","max_price":5,"npc":"innkeeper","timeout_ms":800});
    let (result, ()) = tokio::join!(call(&app, "wait_for", args.clone()), async {
        observations::subscribed(&shop, 1).await;
        let mut page = select_item(&shop, &mut registry, 3, 1);
        page.interaction = ModelDialogInteraction::Items(vec![item(299, "Tea", Some(5), Some(2))]);
        commit_update(
            &shop,
            &mut registry,
            StateUpdate::Dialog(DialogUpdate::Changed(page)),
        );
    });
    let data = &result["structuredContent"];
    assert_eq!(data["dialog_revision"], 11, "{result}");
    assert_eq!(data["index"], 299);
    assert_eq!(data["price"], 5);
    assert_eq!(data["available_quantity"], 2);
    assert_eq!(data["name"], "Tea");
    let again = call(&app, "wait_for", args).await;
    assert_eq!(again["structuredContent"]["index"], 299);
    let single = catalog("Buy", vec![item(5, "Tea", Some(8), None)]).0;
    let result = routed_with_state(
        single,
        "wait_for",
        json!({"client":"42","condition":"shop_item_available","name":"Tea","timeout_ms":100}),
        None,
        None,
    )
    .await;
    assert_eq!(result["price"], 8);
}

#[tokio::test]
async fn merchant_waits_reject_invalid_filters_and_ignore_unrelated_and_pending_pages() {
    let (bank, _) = catalog("Withdraw Item", vec![item(3, "Tea", Some(1), Some(3))]);
    let (sale, _) = quoted("Sell", SALE);
    let mut pending = confirmation(SALE);
    pending.dialog.as_mut().unwrap().response_pending = true;
    let lost = state_with_snapshot(current(&bank));
    for (state, mut args) in [
        (
            bank.clone(),
            json!({"condition":"shop_item_available","name":"Tea"}),
        ),
        (
            bank.clone(),
            json!({"condition":"merchant_service_ready","service":"buy"}),
        ),
        (
            bank,
            json!({"condition":"merchant_service_ready","npc":"Other"}),
        ),
        (lost, json!({"condition":"merchant_service_ready"})),
        (
            sale.clone(),
            json!({"condition":"merchant_service_ready","service":"sell"}),
        ),
        (
            sale.clone(),
            json!({"condition":"sell_quote_ready","npc":22}),
        ),
        (sale, json!({"condition":"repair_quote_ready"})),
        (
            state_with_snapshot(pending),
            json!({"condition":"sell_quote_ready"}),
        ),
        (
            state_with_snapshot(confirmation("I'll buy that.")),
            json!({"condition":"sell_quote_ready"}),
        ),
    ] {
        args["client"] = json!("42");
        args["timeout_ms"] = json!(35);
        denied(&state, "wait_for", args, "wait_timeout").await;
    }
    for args in [
        json!({"condition":"merchant_service_ready","service":"fix_all_items"}),
        json!({"condition":"merchant_service_ready","npc":0}),
        json!({"condition":"repair_quote_ready","npc":" "}),
        json!({"condition":"sell_quote_ready","npc":"x".repeat(256)}),
        json!({"condition":"shop_item_available","name":" "}),
        json!({"condition":"shop_item_available","name":"Tea","max_price":-1}),
        json!({"condition":"shop_item_available","name":"Tea","quantity":2}),
    ] {
        rejected(game_snapshot(), "wait_for", args).await;
    }
}

#[tokio::test]
async fn sell_quote_requires_complete_wording_and_distinct_yes_no_rows() {
    let one = routed(
        confirmation("I'll give you 1 coin for that.  Fair enough?"),
        "get_sell_quote",
        json!({"client":"42"}),
        None,
        None,
    )
    .await;
    assert_eq!(one["price"], 1);
    let mut duplicate = confirmation(SALE);
    if let ModelDialogInteraction::Choices(choices) =
        &mut duplicate.dialog.as_mut().unwrap().interaction
    {
        choices[1].index = 0;
    }
    for snapshot in [
        duplicate,
        confirmation(REPAIR),
        confirmation("I'll give you -1 coins for that. Fair enough?"),
        confirmation("I'll give you 4294967296 coins for that. Fair enough?"),
        confirmation("I'll give you 250 coins for that. Fair enough? Extra"),
        confirmation("I'll give you 250 coins for those. Fair enough?"),
    ] {
        let state = state_with_snapshot(snapshot);
        denied(
            &state,
            "get_sell_quote",
            json!({"client":"42"}),
            "sell_quote_unavailable",
        )
        .await;
    }
    let unknown = state_with_snapshot(confirmation("Sell all?"));
    denied(
        &unknown,
        "respond_to_quote",
        json!({"client":"42","revision":7,"action":"accept"}),
        "quote_unavailable",
    )
    .await;
}

#[tokio::test]
async fn returning_an_item_to_the_same_slot_does_not_restore_a_quote() {
    let (state, mut registry) = quoted("Sell", SALE);
    let mut original = current(&state);
    let mut empty = original.clone();
    empty.revision += 1;
    empty.character.as_mut().unwrap().inventory = Some(Vec::new());
    commit_change(&state, &mut registry, replacement(empty));
    original.revision += 2;
    commit_change(&state, &mut registry, replacement(original));
    denied(
        &state,
        "respond_to_quote",
        json!({"client":"42","revision":11,"action":"accept"}),
        "unverified_quote",
    )
    .await;
}

#[tokio::test]
async fn service_wait_tracks_the_committed_menu_selection_and_ignores_pending_pages() {
    let (state, mut registry) = state_and_registry_with_snapshot(menu("Sell"));
    let app = enabled(state.clone());
    let args = json!({"client":"42","condition":"merchant_service_ready","npc":"Innkeeper","timeout_ms":800});
    let (reply, ()) = tokio::join!(call(&app, "wait_for", args), async {
        observations::subscribed(&state, 1).await;
        let mut page = select_item(&state, &mut registry, 4, 1);
        page.interaction = ModelDialogInteraction::Inventory(vec![row(6, 1)]);
        commit_update(
            &state,
            &mut registry,
            StateUpdate::Dialog(DialogUpdate::Changed(page)),
        );
    });
    assert_eq!(reply["structuredContent"]["service"], "sell", "{reply}");
    assert_eq!(reply["structuredContent"]["dialog_revision"], 9);
}
