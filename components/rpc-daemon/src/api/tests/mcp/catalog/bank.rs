use super::*;
use darpc_model::DialogInput;
use darpc_protocol::DialogText;

fn bank(service: &str, maximum_bytes: u8) -> (ApiState, Registry) {
    service_page(
        service,
        ModelDialogInteraction::Input(DialogInput {
            prolog: Some("Balance: 1,200 coins. Amount:".into()),
            maximum_bytes,
            epilog: Some("gold (fee may apply)".into()),
        }),
    )
}

#[tokio::test]
async fn bank_prompt_preserves_terms_and_submits_only_the_requested_digits() {
    for (label, service, tool, amount, npc) in [
        (
            "Deposit Money",
            "deposit_money",
            "deposit_gold",
            99,
            json!(3),
        ),
        (
            "Withdraw Money",
            "withdraw_money",
            "withdraw_gold",
            1000,
            json!("INNkeeper"),
        ),
    ] {
        let (state, _) = bank(label, 4);
        let prompt = routed_with_state(
            state.clone(),
            "get_bank_prompt",
            json!({"client":"42"}),
            None,
            None,
        )
        .await;
        assert_eq!(prompt["revision"], 9, "{prompt}");
        assert_eq!(prompt["service"], service);
        assert_eq!(prompt["npc"], "Innkeeper");
        assert_eq!(prompt["npc_id"], 3);
        assert_eq!(prompt["gold"], 99);
        assert_eq!(prompt["content"], "How can I help?");
        assert_eq!(prompt["prolog"], "Balance: 1,200 coins. Amount:");
        assert_eq!(prompt["epilog"], "gold (fee may apply)");
        assert_eq!(prompt["maximum_bytes"], 4);
        let fresh = current(&state);
        routed_with_state(
            state,
            tool,
            json!({"client":"silo","revision":prompt["revision"],"amount":amount,"npc":npc}),
            Some((SnapshotFreshness::Fresh, fresh)),
            Some(CommandKind::Dialog(DialogCommand {
                revision: 9,
                action: DialogAction::Input(DialogText::new(&amount.to_string()).unwrap()),
            })),
        )
        .await;
    }
}

#[tokio::test]
async fn banking_requires_the_matching_service_and_continuous_history() {
    let (deposit, mut registry) = bank("Deposit Money", 4);
    let (withdraw, _) = bank("Withdraw Money", 4);
    let args = json!({"client":"42","revision":9,"amount":1});
    denied(
        &deposit,
        "withdraw_gold",
        args.clone(),
        "wrong_merchant_page",
    )
    .await;
    denied(
        &withdraw,
        "deposit_gold",
        args.clone(),
        "wrong_merchant_page",
    )
    .await;
    for unrelated in [
        state_with_snapshot(current(&deposit)),
        bank("Sell", 4).0,
        catalog("Withdraw Item", vec![]).0,
    ] {
        denied(
            &unrelated,
            "get_bank_prompt",
            json!({"client":"42"}),
            "wrong_merchant_page",
        )
        .await;
        denied(
            &unrelated,
            "deposit_gold",
            args.clone(),
            "wrong_merchant_page",
        )
        .await;
        denied(
            &unrelated,
            "withdraw_gold",
            args.clone(),
            "wrong_merchant_page",
        )
        .await;
    }

    let mut page = current(&deposit).dialog.unwrap();
    page.response_pending = true;
    page.revision += 1;
    commit_update(
        &deposit,
        &mut registry,
        StateUpdate::Dialog(DialogUpdate::Submitted {
            state: page.clone(),
            previous_revision: 9,
            submission: DialogSubmission::Input { input: "1".into() },
        }),
    );
    denied(&deposit, "deposit_gold", args, "dialog_pending").await;
    denied(
        &deposit,
        "get_bank_prompt",
        json!({"client":"42"}),
        "dialog_pending",
    )
    .await;
    // A subsequent free-text prompt is no longer the direct reply to Deposit Money.
    page.revision += 1;
    page.response_pending = false;
    commit_update(
        &deposit,
        &mut registry,
        StateUpdate::Dialog(DialogUpdate::Changed(page)),
    );
    denied(
        &deposit,
        "deposit_gold",
        json!({"client":"42","revision":11,"amount":1}),
        "wrong_merchant_page",
    )
    .await;
}

#[tokio::test]
async fn bank_rejects_stale_wrong_and_unaffordable_requests_before_refresh() {
    let (state, _) = bank("Deposit Money", 3);
    for (input, code) in [
        (json!({"revision":8,"amount":1}), "stale_dialog"),
        (
            json!({"revision":9,"amount":1,"npc":"Other"}),
            "wrong_merchant",
        ),
        (
            json!({"revision":9,"amount":1,"npc":0}),
            "invalid_merchant_request",
        ),
        (json!({"revision":9,"amount":100}), "insufficient_gold"),
    ] {
        let mut args = input;
        args["client"] = json!("42");
        denied(&state, "deposit_gold", args, code).await;
    }
    denied(
        &bank("Withdraw Money", 2).0,
        "withdraw_gold",
        json!({"client":"42","revision":9,"amount":100}),
        "invalid_merchant_request",
    )
    .await;
    denied(
        &bank("Withdraw Money", 10).0,
        "withdraw_gold",
        json!({"client":"42","revision":9,"amount":u32::MAX}),
        "gold_overflow",
    )
    .await;
    for tool in ["deposit_gold", "withdraw_gold"] {
        for invalid in [
            json!({"revision":9}),
            json!({"amount":1}),
            json!({"revision":0,"amount":1}),
            json!({"revision":9,"amount":0}),
            json!({"revision":9,"amount":-2}),
            json!({"revision":9,"amount":"10"}),
            json!({"revision":9,"amount":1.5}),
            json!({"revision":9,"amount":4294967296_u64}),
            json!({"revision":9,"amount":1,"all":true}),
        ] {
            rejected(game_snapshot(), tool, invalid).await;
        }
    }
}

#[tokio::test]
async fn gold_submission_rechecks_the_prompt_character_and_balance() {
    let (deposit, _) = bank("Deposit Money", 4);
    let (withdraw, _) = bank("Withdraw Money", 4);
    let mut prompt = current(&deposit);
    prompt.dialog.as_mut().unwrap().content = Some("Different terms".into());
    let mut other = current(&withdraw);
    other.character.as_mut().unwrap().id = Some(555);
    let mut poor = current(&deposit);
    poor.character.as_mut().unwrap().gold = 19;
    let mut full = current(&withdraw);
    full.character.as_mut().unwrap().gold = u32::MAX - 19;
    for (state, tool, fresh, code) in [
        (&deposit, "deposit_gold", prompt, "stale_dialog"),
        (&withdraw, "withdraw_gold", other, "stale_dialog"),
        (&deposit, "deposit_gold", poor, "insufficient_gold"),
        (&withdraw, "withdraw_gold", full, "gold_overflow"),
    ] {
        let result = routed_with_state(
            state.clone(),
            tool,
            json!({"client":"42","revision":9,"amount":20}),
            Some((SnapshotFreshness::Fresh, fresh)),
            None,
        )
        .await;
        assert_eq!(result["error"]["code"], code, "{result}");
    }
}

#[tokio::test]
async fn eligible_items_match_the_picker_and_inventory_in_the_same_observation() {
    for (label, service) in [
        ("Sell", "sell"),
        ("Fix Item", "fix_item"),
        ("Deposit Item", "deposit_item"),
    ] {
        let (state, _) = picker(label);
        let data = routed_with_state(
            state.clone(),
            "get_eligible_inventory_items",
            json!({"client":"42","name":"bEL","slot":1}),
            None,
            None,
        )
        .await;
        assert_eq!(data["service"], service, "{data}");
        assert_eq!(data["revision"], 9);
        assert_eq!(data["npc_id"], 3);
        assert_eq!(data["total"], 1);
        let belt = &data["items"][0];
        assert_eq!(belt["index"], 6);
        assert_eq!(belt["slot"], 1);
        assert_eq!(belt["name"], "Dark Belt");
        assert_eq!(belt["quantity"], 3);
        assert_eq!(belt["durability"], 41);
        for mut args in [json!({"slot":1}), json!({"name":"DARK belt"})] {
            args["client"] = json!("42");
            args["condition"] = json!("merchant_item_eligible");
            args["npc"] = json!("innkeeper");
            args["service"] = json!(service);
            args["timeout_ms"] = json!(100);
            let found = routed_with_state(state.clone(), "wait_for", args, None, None).await;
            assert_eq!(found["dialog_revision"], 9, "{found}");
            assert_eq!(found["service"], service);
            for field in ["index", "name", "slot", "quantity", "durability"] {
                assert_eq!(found[field], belt[field]);
            }
        }
        for args in [
            json!({"client":"42","name":"hat","slot":1}),
            json!({"client":"42","name":"belt","slot":2}),
        ] {
            let data = routed_with_state(
                state.clone(),
                "get_eligible_inventory_items",
                args,
                None,
                None,
            )
            .await;
            assert_eq!(data["items"], json!([]));
            assert_eq!(data["total"], 0);
        }
    }
}

#[tokio::test]
async fn an_empty_picker_is_distinct_from_missing_history_and_stale_inventory() {
    let (empty, _) = service_page("Sell", ModelDialogInteraction::Inventory(vec![]));
    let args = json!({"client":"42"});
    let data = routed_with_state(
        empty.clone(),
        "get_eligible_inventory_items",
        args.clone(),
        None,
        None,
    )
    .await;
    assert_eq!(data["items"], json!([]));
    for state in [
        state_with_snapshot(current(&empty)),
        catalog("Buy", vec![]).0,
        bank("Deposit Money", 2).0,
    ] {
        denied(
            &state,
            "get_eligible_inventory_items",
            args.clone(),
            "wrong_merchant_page",
        )
        .await;
    }
    let mut changed = row(6, 1);
    changed.sprite = Some(500);
    for rows in [
        vec![row(6, 2)],
        vec![changed],
        vec![row(6, 1), row(7, 1)],
        vec![row(6, 1), row(6, 2)],
    ] {
        let (state, _) = service_page("Sell", ModelDialogInteraction::Inventory(rows));
        denied(
            &state,
            "get_eligible_inventory_items",
            args.clone(),
            "stale_item",
        )
        .await;
        denied(
            &state,
            "wait_for",
            json!({"client":"42","condition":"merchant_item_eligible","slot":1,"timeout_ms":30}),
            "wait_timeout",
        )
        .await;
    }
    let (state, _) = picker("Deposit Item");
    for args in [
        json!({"client":"42","name":" "}),
        json!({"client":"42","slot":0}),
        json!({"client":"42","slot":60}),
    ] {
        denied(
            &state,
            "get_eligible_inventory_items",
            args,
            "invalid_merchant_request",
        )
        .await;
    }
}

#[tokio::test]
async fn bank_wait_respects_unknown_quantities_and_finds_a_reported_minimum_on_one_row() {
    let (state, mut registry) = catalog(
        "Withdraw Item",
        vec![
            item(1, "Tea", None, Some(0)),
            item(2, "Tea", None, None),
            item(3, "Tea", None, Some(2)),
            item(4, "Tea", None, Some(2)),
            item(5, "Green Tea", None, Some(10)),
        ],
    );
    let mut args = json!({"client":"42","condition":"bank_item_available","name":"tEA","npc":3,"timeout_ms":800});
    let data = routed_with_state(state.clone(), "wait_for", args.clone(), None, None).await;
    assert_eq!(data["index"], 2, "{data}");
    assert_eq!(data.get("available_quantity"), Some(&Value::Null));
    args["min_quantity"] = json!(4);
    let app = enabled(state.clone());
    let (result, ()) = tokio::join!(call(&app, "wait_for", args), async {
        observations::subscribed(&state, 1).await;
        let mut page = select_item(&state, &mut registry, 3, 1);
        page.interaction = ModelDialogInteraction::Items(vec![item(299, "Tea", Some(8), Some(4))]);
        commit_update(
            &state,
            &mut registry,
            StateUpdate::Dialog(DialogUpdate::Changed(page)),
        );
    });
    let data = &result["structuredContent"];
    assert_eq!(data["dialog_revision"], 11, "{result}");
    assert_eq!(data["index"], 299);
    assert_eq!(data["available_quantity"], 4);
    assert_eq!(data["name"], "Tea");
    assert!(data.get("price").is_none());
}

#[tokio::test]
async fn merchant_waits_ignore_other_services_speakers_and_partial_names() {
    let (sale, _) = picker("Sell");
    let (shop, _) = catalog("Buy", vec![item(3, "Tea", Some(1), Some(3))]);
    let (bank, _) = catalog("Withdraw Item", vec![item(3, "Tea", None, Some(3))]);
    for (state, mut args) in [
        (
            sale.clone(),
            json!({"condition":"merchant_item_eligible","name":"Belt"}),
        ),
        (
            sale.clone(),
            json!({"condition":"merchant_item_eligible","slot":1,"npc":"Other"}),
        ),
        (
            sale.clone(),
            json!({"condition":"merchant_item_eligible","slot":1,"service":"fix_item"}),
        ),
        (
            state_with_snapshot(current(&sale)),
            json!({"condition":"merchant_item_eligible","slot":1}),
        ),
        (
            shop,
            json!({"condition":"bank_item_available","name":"Tea"}),
        ),
        (
            bank,
            json!({"condition":"bank_item_available","name":"Tea","npc":77}),
        ),
    ] {
        args["client"] = json!("42");
        args["timeout_ms"] = json!(30);
        denied(&state, "wait_for", args, "wait_timeout").await;
    }
    for args in [
        json!({"condition":"merchant_item_eligible"}),
        json!({"condition":"merchant_item_eligible","slot":60}),
        json!({"condition":"merchant_item_eligible","slot":1,"name":"Belt"}),
        json!({"condition":"merchant_item_eligible","slot":1,"service":"buy"}),
        json!({"condition":"merchant_item_eligible","slot":1,"npc":0}),
        json!({"condition":"merchant_item_eligible","name":" "}),
        json!({"condition":"bank_item_available","name":" "}),
        json!({"condition":"bank_item_available","name":"Tea","min_quantity":0}),
        json!({"condition":"bank_item_available","name":"Tea","min_quantity":256}),
        json!({"condition":"bank_item_available","name":"Tea","npc":" "}),
    ] {
        rejected(game_snapshot(), "wait_for", args).await;
    }
}

fn gold_changes(values: &[u32]) -> Vec<ConnectionEvent> {
    individually(
        values
            .iter()
            .map(|&gold| {
                StateUpdate::Status(StatusUpdate {
                    gold: Some(gold),
                    ..Default::default()
                })
            })
            .collect(),
    )
}

#[tokio::test]
async fn gold_thresholds_are_inclusive_at_both_balance_limits() {
    for (condition, threshold, sequence) in [
        ("gold_at_least", 99, vec![]),
        ("gold_at_most", 99, vec![]),
        ("gold_at_least", u32::MAX, vec![100, u32::MAX]),
        ("gold_at_most", 0, vec![50, 0]),
    ] {
        let args =
            json!({"client":"42","condition":condition,"threshold":threshold,"timeout_ms":500});
        let data = if sequence.is_empty() {
            routed(game_snapshot(), "wait_for", args, None, None).await
        } else {
            wait_during(args, gold_changes(&sequence)).await
        };
        assert_eq!(data["gold"], threshold, "{data}");
        assert_eq!(data["condition"], condition);
    }
}

#[tokio::test]
async fn gold_delta_compares_every_observation_to_the_fixed_starting_balance() {
    for (from, delta, sequence) in [
        (100, -1_i64, vec![]),
        (99, 20, vec![90, 110, 120, 119]),
        (99, -20, vec![100, 80, 78, 79]),
        (0, i64::from(u32::MAX), vec![u32::MAX]),
        (u32::MAX, -i64::from(u32::MAX), vec![0]),
    ] {
        let args = json!({"client":"42","condition":"gold_delta","from":from,"delta":delta,"timeout_ms":500});
        let data = if sequence.is_empty() {
            routed(game_snapshot(), "wait_for", args, None, None).await
        } else {
            wait_during(args, gold_changes(&sequence)).await
        };
        assert_eq!(data["previous_gold"], from, "{data}");
        assert_eq!(data["delta"], delta);
        assert_eq!(data["gold"], i64::from(from) + delta);
    }
}

#[tokio::test]
async fn gold_waits_reject_missing_and_impossible_targets() {
    for args in [
        json!({"condition":"gold_at_least"}),
        json!({"condition":"gold_at_most","threshold":-1}),
        json!({"condition":"gold_delta","delta":1}),
        json!({"condition":"gold_delta","from":1}),
        json!({"condition":"gold_delta","from":0,"delta":-1}),
        json!({"condition":"gold_delta","from":1,"delta":0}),
        json!({"condition":"gold_delta","from":u32::MAX,"delta":1}),
        json!({"condition":"gold_delta","from":u32::MAX,"delta":i64::MAX}),
        json!({"condition":"gold_delta","from":0,"delta":i64::MIN}),
    ] {
        rejected(game_snapshot(), "wait_for", args).await;
    }
}
