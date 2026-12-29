mod bank;
mod quotes;

use super::{
    observations::{batch, replacement, wait_during},
    *,
};
use darpc_model::{DialogItem, DialogSlot, DialogSubmission, DialogUpdate, StatusUpdate};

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

async fn denied(state: &ApiState, tool: &str, args: Value, code: &str) {
    let response = routed_with_state(state.clone(), tool, args, None, None).await;
    assert_eq!(response["error"]["code"], code, "{response}");
}

fn item(index: u16, name: &str, value: Option<u32>, available_quantity: Option<u8>) -> DialogItem {
    DialogItem {
        index,
        sprite: 1,
        color: 0,
        name: Some(name.into()),
        description: None,
        value,
        available_quantity,
    }
}

// Each committed batch publishes one observation, even with multiple updates.
fn individually(updates: Vec<StateUpdate>) -> Vec<ConnectionEvent> {
    let ConnectionEvent::StateEvents {
        pid,
        identity,
        events,
    } = batch(updates)
    else {
        unreachable!()
    };
    events
        .into_iter()
        .map(|event| ConnectionEvent::StateEvents {
            pid,
            identity,
            events: vec![event],
        })
        .collect()
}

fn menu(service: &str) -> ModelClientSnapshot {
    let mut snapshot = game_snapshot();
    let root = snapshot.dialog.as_mut().unwrap();
    root.kind = ModelDialogKind::Merchant;
    root.interaction = ModelDialogInteraction::Choices(vec![ModelDialogChoice {
        index: 4,
        text: service.into(),
    }]);
    snapshot
}

fn catalog(service: &str, rows: Vec<DialogItem>) -> (ApiState, Registry) {
    service_page(service, ModelDialogInteraction::Items(rows))
}

fn service_page(service: &str, interaction: ModelDialogInteraction) -> (ApiState, Registry) {
    let snapshot = menu(service);
    let mut pending = snapshot.dialog.clone().unwrap();
    pending.revision = 8;
    pending.response_pending = true;
    let mut page = pending.clone();
    page.revision = 9;
    page.response_pending = false;
    page.interaction = interaction;
    let (state, mut registry) = state_and_registry_with_snapshot(snapshot);
    let updates = vec![
        StateUpdate::Dialog(DialogUpdate::Submitted {
            state: pending,
            previous_revision: 7,
            submission: DialogSubmission::Select {
                index: 4,
                quantity: 1,
            },
        }),
        StateUpdate::Dialog(DialogUpdate::Changed(page)),
    ];
    if service == "Buy" {
        for event in individually(updates) {
            commit_change(&state, &mut registry, event);
        }
    } else {
        commit_change(&state, &mut registry, batch(updates));
    }
    (state, registry)
}

fn current(state: &ApiState) -> ModelClientSnapshot {
    state.snapshot().clients[0]
        .game_snapshot
        .as_deref()
        .unwrap()
        .clone()
}

#[tokio::test]
async fn browse_filters_before_paging_and_preserves_original_indexes() {
    let rows = vec![
        item(1, "Spiced Rum", Some(50), None),
        item(2, "Tea", Some(5), None),
        item(299, "Rum", Some(15), Some(4)),
        item(300, "Dark Rum", Some(20), None),
    ];
    let (shop, _) = catalog("Buy", rows.clone());
    let args = json!({"client":"silo","name":"rUM","skip":1,"count":1});
    let list = routed_with_state(shop, "get_shop_items", args.clone(), None, None).await;
    assert_eq!(list["total"], 3, "{list}");
    assert_eq!(list["revision"], 9);
    assert_eq!(list["npc"], "Innkeeper");
    assert_eq!(list["npc_id"], 3);
    assert_eq!(
        list["items"],
        json!([{"index":299,"name":"Rum","price":15,"available_quantity":4}])
    );

    let (bank, _) = catalog("Withdraw Item", rows);
    let stored = routed_with_state(bank.clone(), "get_bank_items", args, None, None).await;
    assert_eq!(
        stored["items"],
        json!([{"index":299,"name":"Rum","available_quantity":4}])
    );
    let all = routed_with_state(bank, "get_bank_items", json!({"client":"42"}), None, None).await;
    assert_eq!(
        all["items"][0].get("available_quantity"),
        Some(&Value::Null)
    );
}

#[tokio::test]
async fn list_requires_the_matching_service_and_continuous_dialog_history() {
    let rows = vec![item(1, "Tea", Some(5), None)];
    let (shop, mut registry) = catalog("Buy", rows.clone());
    let mut same = current(&shop);
    let (bank, _) = catalog("Withdraw Item", rows.clone());
    let (other, _) = catalog("Sell", rows);
    let args = json!({"client":"42"});
    for (state, tool) in [
        (bank.clone(), "get_shop_items"),
        (shop.clone(), "get_bank_items"),
        (state_with_snapshot(same.clone()), "get_shop_items"),
        (other, "get_shop_items"),
    ] {
        let response = routed_with_state(state, tool, args.clone(), None, None).await;
        assert_eq!(
            response["error"]["code"], "wrong_merchant_page",
            "{response}"
        );
    }
    let denied = routed_with_state(
        bank,
        "buy_item",
        json!({"client":"42","revision":9,"name":"Tea"}),
        None,
        None,
    )
    .await;
    assert_eq!(denied["error"]["code"], "wrong_merchant_page");
    same.revision += 1;
    same.character.as_mut().unwrap().gold += 5;
    commit_change(&shop, &mut registry, replacement(same.clone()));
    let data = routed_with_state(shop.clone(), "get_shop_items", args.clone(), None, None).await;
    assert_eq!(data["total"], 1);
    same.revision += 1;
    same.dialog.as_mut().unwrap().revision += 1;
    commit_change(&shop, &mut registry, replacement(same));
    let data = routed_with_state(shop, "get_shop_items", args, None, None).await;
    assert_eq!(data["error"]["code"], "wrong_merchant_page");
}

fn commit_update(state: &ApiState, registry: &mut Registry, update: StateUpdate) {
    let previous = current(state);
    commit_change(
        state,
        registry,
        ConnectionEvent::StateEvents {
            pid: 42,
            identity: RegistryClientIdentity::from_hello(hello()),
            events: vec![StateEvent {
                sequence: previous.event_sequence + 1,
                revision: previous.revision + 1,
                tick_ms: previous.updated_tick_ms + 10,
                update,
            }],
        },
    );
}

fn select_item(
    state: &ApiState,
    registry: &mut Registry,
    index: u16,
    quantity: u8,
) -> ModelDialogState {
    let mut page = current(state).dialog.unwrap();
    let previous_revision = page.revision;
    page.revision += 1;
    page.response_pending = true;
    commit_update(
        state,
        registry,
        StateUpdate::Dialog(DialogUpdate::Submitted {
            state: page.clone(),
            previous_revision,
            submission: DialogSubmission::Select { index, quantity },
        }),
    );
    page.revision += 1;
    page.response_pending = false;
    page
}

#[tokio::test]
async fn shop_refresh_after_purchase_keeps_the_list_readable() {
    let (shop, mut registry) = catalog("Buy", vec![item(3, "Tea", Some(5), None)]);
    let app = enabled(shop.clone());
    let args = json!({"client":"42"});
    let mut page = select_item(&shop, &mut registry, 3, 1);
    let pending = call(&app, "get_shop_items", args.clone()).await;
    assert_eq!(
        pending["structuredContent"]["error"]["code"],
        "dialog_pending"
    );
    commit_update(
        &shop,
        &mut registry,
        StateUpdate::Status(StatusUpdate {
            gold: Some(94),
            ..StatusUpdate::default()
        }),
    );
    // The service carries over, but the NPC can change prices and row indexes.
    page.interaction = ModelDialogInteraction::Items(vec![item(7, "Tea", Some(6), None)]);
    commit_update(
        &shop,
        &mut registry,
        StateUpdate::Dialog(DialogUpdate::Changed(page)),
    );
    let reply = call(&app, "get_shop_items", args.clone()).await;
    let data = &reply["structuredContent"];
    assert_eq!(data["revision"], 11, "{data}");
    assert_eq!(data["items"][0]["price"], 6);
    assert_eq!(data["items"][0]["index"], 7);
    let stale = call(
        &app,
        "buy_item",
        json!({"client":"42","name":"Tea","revision":9}),
    )
    .await;
    assert_eq!(stale["structuredContent"]["error"]["code"], "stale_dialog");
    let page = select_item(&shop, &mut registry, 7, 1);
    commit_update(
        &shop,
        &mut registry,
        StateUpdate::Dialog(DialogUpdate::Changed(page)),
    );
    let reply = call(&app, "get_shop_items", args).await;
    assert_eq!(reply["structuredContent"]["revision"], 13, "{reply}");
}

#[tokio::test]
async fn item_selection_cannot_create_or_switch_services() {
    for (service, index, quantity, target) in [
        ("Withdraw Item", 3, 1, 3), // A refreshed bank list is still a bank list.
        ("Sell", 3, 1, 3),          // Unknown item list.
        ("Buy", 3, 1, 8),           // Different NPC.
        ("Buy", 1, 1, 3),           // Missing row.
        ("Buy", 3, 2, 3),           // Unsupported quantity.
    ] {
        let (state, mut registry) = catalog(service, vec![item(3, "Tea", Some(5), None)]);
        let mut next = select_item(&state, &mut registry, index, quantity);
        next.target.id = target;
        commit_update(
            &state,
            &mut registry,
            StateUpdate::Dialog(DialogUpdate::Changed(next)),
        );
        let app = enabled(state);
        let args = json!({"client":"42"});
        let shop = call(&app, "get_shop_items", args.clone()).await;
        assert_eq!(
            shop["structuredContent"]["error"]["code"], "wrong_merchant_page",
            "{shop}"
        );
        if service == "Withdraw Item" {
            let bank = call(&app, "get_bank_items", args).await;
            assert_eq!(bank["structuredContent"]["revision"], 11, "{bank}");
        }
    }
}

#[tokio::test]
async fn purchase_refreshes_and_selects_exactly_one_reviewed_row() {
    for (order, quantity) in [
        (
            json!({"index":299,"name":"Rum","quantity":2,"max_price":30}),
            2,
        ),
        (json!({"name":"rUm","index":299}), 1),
        (json!({"name":"tea","max_price":5}), 1),
    ] {
        let (state, _) = catalog(
            "Buy",
            vec![
                item(4, "Rum", Some(20), Some(1)),
                item(299, "Rum", Some(15), Some(4)),
                item(6, "Tea", Some(5), None),
            ],
        );
        let fresh = current(&state);
        let mut args = json!({"client":"42","revision":9});
        args.as_object_mut()
            .unwrap()
            .extend(order.as_object().unwrap().clone());
        let index = if args["name"] == "tea" { 6 } else { 299 };
        routed_with_state(
            state,
            "buy_item",
            args,
            Some((SnapshotFreshness::Fresh, fresh)),
            Some(CommandKind::Dialog(DialogCommand {
                revision: 9,
                action: DialogAction::Select { index, quantity },
            })),
        )
        .await;
    }
}

#[tokio::test]
async fn invalid_orders_and_browse_limits_never_reach_the_client() {
    let (shop, _) = catalog(
        "Buy",
        vec![
            item(5, "Rum", Some(15), Some(4)),
            item(7, "Rum", Some(15), Some(1)),
            item(2, "Tea", Some(5), None),
            item(3, "Tea", Some(10), None),
            item(4, "Coffee", Some(10), None),
            item(8, "Water", None, None),
            item(9, "Sword", Some(100), None),
            item(10, "Gem", Some(u32::MAX), Some(2)),
        ],
    );
    let (tx, rx) = mpsc::sync_channel(1);
    let app = enabled(shop.with_command_sender(tx));
    for (order, code) in [
        (json!({"name":"Rum"}), "ambiguous_item_name"),
        (json!({"name":"Tea","index":2}), "ambiguous_item_name"),
        (
            json!({"name":"Coffee","quantity":2}),
            "invalid_merchant_request",
        ),
        (
            json!({"name":"Rum","index":5,"quantity":2,"max_price":29}),
            "price_exceeded",
        ),
        (
            json!({"name":"Gem","quantity":2,"max_price":u32::MAX}),
            "price_exceeded",
        ),
        (json!({"name":"Water"}), "price_unavailable"),
        (json!({"name":"Sword"}), "insufficient_gold"),
        (json!({"name":"Rum","revision":8}), "stale_dialog"),
        (
            json!({"name":"Rum","index":5,"quantity":5}),
            "invalid_merchant_request",
        ),
        (
            json!({"name":"Rum","index":7,"quantity":2}),
            "invalid_merchant_request",
        ),
        (json!({"name":"Rum","index":8}), "invalid_merchant_request"),
        (
            json!({"name":"Rum","index":5,"quantity":0}),
            "invalid_merchant_request",
        ),
        (json!({"name":"ru"}), "invalid_merchant_request"),
        (json!({"name":" "}), "invalid_merchant_request"),
    ] {
        let mut args = json!({"client":"42","revision":9});
        args.as_object_mut()
            .unwrap()
            .extend(order.as_object().unwrap().clone());
        let reply = call(&app, "buy_item", args).await;
        assert_eq!(
            reply["structuredContent"]["error"]["code"], code,
            "{order}: {reply}"
        );
    }
    for mut args in [
        json!({"count":0}),
        json!({"count":101}),
        json!({"name":" "}),
    ] {
        args["client"] = json!("42");
        let reply = call(&app, "get_shop_items", args).await;
        assert_eq!(
            reply["structuredContent"]["error"]["code"],
            "invalid_merchant_request"
        );
    }
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn purchase_stops_if_price_character_or_available_gold_changes_during_refresh() {
    let (shop, _) = catalog("Buy", vec![item(4, "Rum", Some(15), None)]);
    let mut price = current(&shop);
    price.dialog.as_mut().unwrap().interaction =
        ModelDialogInteraction::Items(vec![item(4, "Rum", Some(16), None)]);
    let mut player = current(&shop);
    player.character.as_mut().unwrap().id = Some(555);
    let mut poor = current(&shop);
    poor.character.as_mut().unwrap().gold = 14;
    for (fresh, code) in [
        (price, "stale_dialog"),
        (player, "stale_dialog"),
        (poor, "insufficient_gold"),
    ] {
        let reply = routed_with_state(
            shop.clone(),
            "buy_item",
            json!({"client":"42","revision":9,"name":"Rum"}),
            Some((SnapshotFreshness::Fresh, fresh)),
            None,
        )
        .await;
        assert_eq!(reply["error"]["code"], code, "{reply}");
    }
}

fn confirmation(prompt: &str) -> ModelClientSnapshot {
    let mut snapshot = game_snapshot();
    let page = snapshot.dialog.as_mut().unwrap();
    page.kind = ModelDialogKind::Merchant;
    page.content = Some(prompt.into());
    page.interaction = ModelDialogInteraction::Choices(vec![
        ModelDialogChoice {
            index: 0,
            text: "Yes".into(),
        },
        ModelDialogChoice {
            index: 1,
            text: "No".into(),
        },
    ]);
    snapshot
}

#[tokio::test]
async fn quote_only_reads_an_unambiguous_single_item_repair_confirmation() {
    for (cost, affordable, shortfall) in [(1, true, 0), (99, true, 0), (150, false, 51)] {
        let unit = if cost == 1 { "coin" } else { "coins" };
        let prompt = format!("I'll need {cost} gold {unit} to fix that.  Ok?");
        let data = routed(
            confirmation(&prompt),
            "get_repair_quote",
            json!({"client":"42"}),
            None,
            None,
        )
        .await;
        assert_eq!(data["revision"], 7, "{data}");
        assert_eq!(data["gold"], 99);
        assert_eq!(data["cost"], cost);
        assert_eq!(data["shortfall"], shortfall);
        assert_eq!(data["affordable"], affordable);
    }
    for prompt in [
        "I'll need 43 gold coins to buy that. Ok?",
        "I'll need -1 gold coins to fix that. Ok?",
        "I'll need 4294967296 gold coins to fix that. Ok?",
        "I'll need 43 gold coins to fix that. Ok? More?",
    ] {
        let data = routed(
            confirmation(prompt),
            "get_repair_quote",
            json!({"client":"42"}),
            None,
            None,
        )
        .await;
        assert_eq!(data["error"]["code"], "repair_quote_unavailable", "{data}");
    }
    let mut page = confirmation("I'll need 43 gold coins to fix that. Ok?");
    page.dialog.as_mut().unwrap().response_pending = true;
    rejected(page.clone(), "get_repair_quote", json!({})).await;
    let dialog = page.dialog.as_mut().unwrap();
    dialog.response_pending = false;
    dialog.interaction = ModelDialogInteraction::Message;
    rejected(page, "get_repair_quote", json!({})).await;
}

#[tokio::test]
async fn dialog_ready_filters_pending_unreadable_and_unrelated_pages() {
    let mut next = game_snapshot().dialog.unwrap();
    next.revision = 8;
    next.interaction = ModelDialogInteraction::Items(vec![]);
    next.target.id = 8;
    let mut updates = vec![StateUpdate::Dialog(DialogUpdate::Changed(next.clone()))];
    next.target.id = 3;
    next.revision += 1;
    next.response_pending = true;
    updates.push(StateUpdate::Dialog(DialogUpdate::Changed(next.clone())));
    next.revision += 1;
    next.response_pending = false;
    updates.push(StateUpdate::Dialog(DialogUpdate::Changed(next)));
    let data = wait_during(json!({"client":"42","condition":"dialog_ready","npc":3,"interaction":"items","timeout_ms":500}),
      individually(updates)).await;
    assert_eq!(data["dialog_revision"], 10, "{data}");
    assert_eq!(data["interaction"], "items");
    assert_eq!(data["npc_id"], 3);
    assert_eq!(data["npc"], "Innkeeper");

    let args = json!({"client":"42","condition":"dialog_ready","npc":"inNKEEPER","interaction":"choices","timeout_ms":100});
    let ready = call(&enabled(state()), "wait_for", args).await;
    assert_eq!(ready["structuredContent"]["dialog_revision"], 7, "{ready}");
    for interaction in [
        ModelDialogInteraction::Protected,
        ModelDialogInteraction::Unsupported,
    ] {
        let mut snapshot = game_snapshot();
        snapshot.dialog.as_mut().unwrap().interaction = interaction;
        let data = routed(
            snapshot,
            "wait_for",
            json!({"client":"42","condition":"dialog_ready","timeout_ms":30}),
            None,
            None,
        )
        .await;
        assert_eq!(data["error"]["code"], "wait_timeout");
    }
    for npc in [json!(0), json!("  "), json!("x".repeat(256))] {
        rejected(
            game_snapshot(),
            "wait_for",
            json!({"condition":"dialog_ready","npc":npc}),
        )
        .await;
    }
}

#[tokio::test]
async fn dialog_closed_matches_an_observed_close_or_an_already_absent_dialog() {
    let mut closed = game_snapshot();
    closed.dialog = None;
    closed.revision += 1;
    let args = json!({"client":"42","condition":"dialog_closed","timeout_ms":500});
    let data = wait_during(args.clone(), vec![replacement(closed.clone())]).await;
    assert_eq!(data["condition"], "dialog_closed", "{data}");
    let immediate = routed(closed, "wait_for", args, None, None).await;
    assert_eq!(immediate["condition"], "dialog_closed");
}

#[tokio::test]
async fn directional_gold_waits_match_the_requested_sign_and_support_a_fixed_balance() {
    for (condition, from, delta) in [
        ("gold_increased", 0, 99_i64),
        ("gold_decreased", u32::MAX, 99 - i64::from(u32::MAX)),
    ] {
        let data = routed(
            game_snapshot(),
            "wait_for",
            json!({"client":"42","condition":condition,"from":from,"timeout_ms":100}),
            None,
            None,
        )
        .await;
        assert_eq!(data["condition"], condition, "{data}");
        assert_eq!(data["previous_gold"], from);
        assert_eq!(data["gold"], 99);
        assert_eq!(data["delta"], delta);
    }
    for (condition, values, delta) in [
        ("gold_increased", [80, 85], 5),
        ("gold_decreased", [120, 0], -120),
    ] {
        let changes = values.map(|gold| {
            StateUpdate::Status(StatusUpdate {
                gold: Some(gold),
                ..StatusUpdate::default()
            })
        });
        let data = wait_during(
            json!({"client":"42","condition":condition,"timeout_ms":500}),
            individually(changes.into()),
        )
        .await;
        assert_eq!(data["previous_gold"], values[0], "{data}");
        assert_eq!(data["gold"], values[1]);
        assert_eq!(data["delta"], delta);
    }
    let mut other = game_snapshot();
    other.revision += 1;
    other.character.as_mut().unwrap().name = Some("Other".into());
    other.character.as_mut().unwrap().gold = 0;
    let result = wait_during(
        json!({"client":"42","condition":"gold_decreased","timeout_ms":60}),
        vec![replacement(other)],
    )
    .await;
    assert_eq!(result["error"]["code"], "wait_timeout", "{result}");
}
