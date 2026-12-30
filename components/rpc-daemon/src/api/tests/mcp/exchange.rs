use super::{
    observations::{batch, wait_during},
    *,
};
use darpc_model::{ExchangeParty, ExchangeUpdate};

async fn read(snapshot: ModelClientSnapshot) -> Value {
    routed(snapshot, "get_exchange", json!({"client":"42"}), None, None).await["exchange"].clone()
}

#[tokio::test]
async fn exchange_round_trips_the_reviewed_offers_including_a_prior_acceptance() {
    assert_eq!(read(game_snapshot()).await, Value::Null);
    let mut snapshot = exchange_snapshot();
    let exchange = snapshot.exchange.as_mut().unwrap();
    exchange.other.accepted = true;
    exchange.other.gold = 15;
    let expected = read(snapshot.clone()).await;
    assert_eq!(
        expected,
        json!({
            "id":1234,"partner":"ZiLo",
            "local":{"items":[{"index":0,"name":"Wine","quantity":2,"sprite":123,"dye_color":4}],"gold":0,"accepted":false},
            "other":{"items":[],"gold":15,"accepted":true}
        })
    );
    routed(
        snapshot,
        "respond_to_exchange",
        json!({"client":"silo","action":"accept","expected":expected}),
        Some(SnapshotFreshness::Fresh),
        Some(CommandKind::Exchange(ExchangeCommand::Accept)),
    )
    .await;
}

#[tokio::test]
async fn opens_for_a_player_and_routes_one_typed_offer_or_cancellation() {
    let target = TransferTarget::Object(1.try_into().unwrap());
    let slot = ItemSlot::new(1).unwrap();
    for (who, offer, command) in [
        (
            json!("eidOLON"),
            json!({"slot":1,"quantity":2}),
            CommandKind::GiveItem(ItemTransfer {
                slot,
                quantity: 2,
                target,
            }),
        ),
        (
            json!(1),
            json!({"gold":99}),
            CommandKind::GiveGold(GoldTransfer { amount: 99, target }),
        ),
    ] {
        routed(
            game_snapshot(),
            "start_exchange",
            json!({"client":"42","target":who,"offer":offer}),
            Some(SnapshotFreshness::Fresh),
            Some(command),
        )
        .await;
    }
    for (offer, command) in [
        (
            json!({"name":"dark belt"}),
            ExchangeCommand::AddItem { slot, quantity: 1 },
        ),
        (json!({"gold":5}), ExchangeCommand::SetGold(5)),
    ] {
        routed(
            exchange_snapshot(),
            "add_to_exchange",
            json!({"client":"42","exchange_id":1234,"partner":"zilo","offer":offer}),
            Some(SnapshotFreshness::Fresh),
            Some(CommandKind::Exchange(command)),
        )
        .await;
    }
    let mut accepted = exchange_snapshot();
    accepted.exchange.as_mut().unwrap().local.accepted = true;
    routed(
        accepted,
        "respond_to_exchange",
        json!({"client":"42","exchange_id":1234,"partner":"ZiLo","action":"cancel"}),
        Some(SnapshotFreshness::Fresh),
        Some(CommandKind::Exchange(ExchangeCommand::Cancel)),
    )
    .await;
}

async fn rejected(snapshot: ModelClientSnapshot, name: &str, mut args: Value) {
    let (sender, receiver) = mpsc::sync_channel(1);
    let app = enabled(state_with_snapshot(snapshot).with_command_sender(sender));
    args["client"] = json!("42");
    if name == "wait_for" {
        args["timeout_ms"] = json!(40);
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
async fn rejects_uncertain_targets_invalid_offers_and_mixed_arguments_before_dispatch() {
    let start = |target: Value| json!({"target":target,"offer":{"gold":1}});
    for target in [
        json!("Innkeeper"),
        json!(2),
        json!(3),
        json!(4),
        json!(0),
        json!("absent"),
    ] {
        rejected(game_snapshot(), "start_exchange", start(target)).await;
    }
    let mut ambiguous = game_snapshot();
    let objects = ambiguous.objects.as_mut().unwrap();
    let mut duplicate = objects[0].clone();
    if let ModelWorldObject::Player { id, .. } = &mut duplicate {
        *id = 5;
    }
    objects.push(duplicate);
    rejected(ambiguous, "start_exchange", start(json!("eidolon"))).await;
    let mut me = game_snapshot();
    me.character.as_mut().unwrap().id = Some(1);
    rejected(me, "start_exchange", start(json!(1))).await;
    rejected(exchange_snapshot(), "start_exchange", start(json!(1))).await;
    for offer in [
        json!({}),
        json!({"gold":0}),
        json!({"gold":100}),
        json!({"gold":1,"slot":1}),
        json!({"slot":1,"name":"Dark Belt"}),
        json!({"slot":1,"quantity":0}),
        json!({"slot":1,"quantity":4}),
        json!({"gold":1,"quantity":1}),
        json!({"slot":0}),
    ] {
        rejected(
            game_snapshot(),
            "start_exchange",
            json!({"target":1,"offer":offer}),
        )
        .await;
    }
    let mut large = game_snapshot();
    large
        .character
        .as_mut()
        .unwrap()
        .inventory
        .as_mut()
        .unwrap()[0]
        .quantity = 300;
    rejected(
        large,
        "start_exchange",
        json!({"target":1,"offer":{"slot":1,"quantity":256}}),
    )
    .await;
    for args in [
        json!({"action":"accept"}),
        json!({"action":"accept","expected":{"id":1234,"partner":"ZiLo"}}),
        json!({"action":"cancel","exchange_id":1234}),
        json!({"action":"cancel","exchange_id":1234,"partner":"ZiLo","expected":{}}),
        json!({"action":"cancel","exchange_id":1234,"partner":"wrong"}),
        json!({"action":"cancel","exchange_id":777,"partner":"ZiLo"}),
    ] {
        rejected(exchange_snapshot(), "respond_to_exchange", args).await;
    }
}

#[tokio::test]
async fn refuses_frozen_full_or_replaced_offers() {
    let add = |offer: Value| json!({"exchange_id":1234,"partner":"ZiLo","offer":offer});
    let gold = add(json!({"gold":1}));
    rejected(game_snapshot(), "add_to_exchange", gold.clone()).await;
    for exchange in [
        ModelExchangeState {
            id: 1,
            ..exchange_snapshot().exchange.unwrap()
        },
        ModelExchangeState {
            partner: "Aster".into(),
            ..exchange_snapshot().exchange.unwrap()
        },
    ] {
        let mut snapshot = game_snapshot();
        snapshot.exchange = Some(exchange);
        rejected(snapshot, "add_to_exchange", gold.clone()).await;
    }
    for local in [true, false] {
        let mut snapshot = exchange_snapshot();
        let e = snapshot.exchange.as_mut().unwrap();
        e.local.accepted = local;
        e.other.accepted = !local;
        if local {
            let expected = read(snapshot.clone()).await;
            rejected(
                snapshot.clone(),
                "respond_to_exchange",
                json!({"action":"accept","expected":expected}),
            )
            .await;
        }
        rejected(snapshot, "add_to_exchange", gold.clone()).await;
    }
    let mut snapshot = exchange_snapshot();
    let offer = &mut snapshot.exchange.as_mut().unwrap().local;
    offer.gold = 1;
    offer.items.resize(8, offer.items[0].clone());
    rejected(snapshot.clone(), "add_to_exchange", gold).await;
    rejected(
        snapshot,
        "add_to_exchange",
        add(json!({"name":"Dark Belt"})),
    )
    .await;
}

#[tokio::test]
async fn rejects_edits_to_any_part_of_the_reviewed_exchange() {
    let expected = read(exchange_snapshot()).await;
    for (pointer, different) in [
        ("/id", json!(1235)),
        ("/partner", json!("Bramble")),
        ("/local/items/0/quantity", json!(1)),
        ("/local/items/0/sprite", json!(22)),
        ("/local/items/0/name", json!("Ale")),
        ("/local/items/0/index", json!(1)),
        ("/local/items/0/dye_color", json!(3)),
        ("/local/gold", json!(5)),
        ("/other/gold", json!(15)),
        ("/other/items", expected["local"]["items"].clone()),
        ("/other/accepted", json!(true)),
        ("/local/accepted", json!(true)),
    ] {
        let mut stale = expected.clone();
        *stale.pointer_mut(pointer).unwrap() = different;
        rejected(
            exchange_snapshot(),
            "respond_to_exchange",
            json!({"action":"accept","expected":stale}),
        )
        .await;
    }
    let mut unknown = expected;
    unknown["local"]["items"][0]["extra"] = json!(0);
    rejected(
        exchange_snapshot(),
        "respond_to_exchange",
        json!({"action":"accept","expected":unknown}),
    )
    .await;
}

async fn changed_during_check(
    initial: ModelClientSnapshot,
    current: ModelClientSnapshot,
    name: &str,
    args: Value,
) {
    let reply = routed_with_snapshot(
        initial,
        name,
        args,
        Some((SnapshotFreshness::Fresh, current)),
        None,
    )
    .await;
    assert_eq!(reply["error"]["code"], "exchange_conflict", "{reply}");
}

#[tokio::test]
async fn a_changed_character_partner_offer_or_stack_during_the_fresh_check_blocks_submission() {
    let expected = read(exchange_snapshot()).await;
    let accept = json!({"client":"42","action":"accept","expected":expected});
    let mut replacement = exchange_snapshot();
    replacement.exchange.as_mut().unwrap().partner = "Aster".into();
    let mut different = exchange_snapshot();
    different.exchange.as_mut().unwrap().other.gold = 1;
    let mut switched = exchange_snapshot();
    switched.character.as_mut().unwrap().id = Some(512);
    for current in [replacement, different, switched, game_snapshot()] {
        changed_during_check(
            exchange_snapshot(),
            current,
            "respond_to_exchange",
            accept.clone(),
        )
        .await;
    }
    let mut changed = game_snapshot();
    if let ModelWorldObject::Player { name, .. } = &mut changed.objects.as_mut().unwrap()[0] {
        *name = Some("Aster".into());
    }
    changed_during_check(
        game_snapshot(),
        changed,
        "start_exchange",
        json!({"client":"42","target":1,"offer":{"gold":1}}),
    )
    .await;
    let mut swapped = exchange_snapshot();
    swapped
        .character
        .as_mut()
        .unwrap()
        .inventory
        .as_mut()
        .unwrap()[0]
        .sprite += 1;
    changed_during_check(
        exchange_snapshot(),
        swapped,
        "add_to_exchange",
        json!({"client":"42","exchange_id":1234,"partner":"ZiLo","offer":{"slot":1}}),
    )
    .await;
}

#[tokio::test]
async fn concurrent_exchange_submissions_fail_closed() {
    let state = state_with_snapshot(exchange_snapshot());
    let identity = RegistryClientIdentity::from_hello(hello());
    let guard = state.begin_exchange_change(identity).unwrap();
    let app = enabled(state.clone());
    let response = call(
        &app,
        "respond_to_exchange",
        json!({"client":"42","action":"cancel","exchange_id":1234,"partner":"ZiLo"}),
    )
    .await;
    assert_eq!(
        response["structuredContent"]["error"]["code"],
        "exchange_busy"
    );
    drop(guard);
    assert!(state.begin_exchange_change(identity).is_ok());
}

#[tokio::test]
async fn exchange_waits_match_current_open_and_accepted_state_without_inventing_changes() {
    let mut snapshot = exchange_snapshot();
    let e = snapshot.exchange.as_mut().unwrap();
    e.other.accepted = true;
    e.local.items[0].quantity = None;
    let app = enabled(state_with_snapshot(snapshot));
    for condition in ["exchange_opened", "exchange_accepted"] {
        let mut args = json!({"client":"42","condition":condition,"exchange_id":1234,"partner":"zilo","timeout_ms":100});
        if condition == "exchange_accepted" {
            args["party"] = json!("other");
        }
        let reply = call(&app, "wait_for", args).await;
        let data = &reply["structuredContent"];
        assert_eq!(
            data["exchange"]["local"]["items"][0]["quantity"], 1,
            "{reply}"
        );
        assert_eq!(data["observation"]["event_sequence"], 2);
        if condition == "exchange_accepted" {
            assert_eq!(data["party"], "other");
        }
    }
    for mut args in [
        json!({"condition":"exchange_opened","partner":"absent"}),
        json!({"condition":"exchange_opened","exchange_id":1}),
        json!({"condition":"exchange_accepted","party":"local"}),
        json!({"condition":"exchange_offer_changed"}),
        json!({"condition":"exchange_completed"}),
        json!({"condition":"exchange_cancelled"}),
    ] {
        args["client"] = json!("42");
        args["timeout_ms"] = json!(30);
        let reply = call(&app, "wait_for", args).await;
        assert_eq!(
            reply["structuredContent"]["error"]["code"], "wait_timeout",
            "{reply}"
        );
    }
    for args in [
        json!({"condition":"exchange_accepted","partner":" "}),
        json!({"condition":"exchange_completed","partner":"é".repeat(128)}),
        json!({"condition":"exchange_cancelled","party":"other"}),
        json!({"condition":"exchange_offer_changed","party":"wrong"}),
        json!({"condition":"exchange_opened","extra":1}),
        json!({"condition":"exchange_accepted","extra":1}),
    ] {
        rejected(game_snapshot(), "wait_for", args).await;
    }
}

async fn during(mut args: Value, updates: Vec<ExchangeUpdate>) -> Value {
    args["client"] = json!("42");
    args["timeout_ms"] = json!(500);
    wait_during(
        args,
        vec![batch(
            updates.into_iter().map(StateUpdate::Exchange).collect(),
        )],
    )
    .await
}

#[tokio::test]
async fn exchange_waits_select_the_first_matching_event_even_if_the_window_already_closed() {
    let mut state = exchange_snapshot().exchange.unwrap();
    let item = state.local.items.pop().unwrap();
    let mut events = vec![ExchangeUpdate::Opened(state.clone())];
    state.local.items.push(item.clone());
    events.push(ExchangeUpdate::ItemAdded {
        state: state.clone(),
        party: ExchangeParty::Local,
        item,
    });
    state.other.gold = 5;
    events.push(ExchangeUpdate::GoldChanged {
        state: state.clone(),
        party: ExchangeParty::Other,
        gold: 5,
    });
    state.other.accepted = true;
    events.push(ExchangeUpdate::Accepted {
        state: state.clone(),
        party: ExchangeParty::Other,
        message: "Ready".into(),
    });
    state.local.accepted = true;
    events.push(ExchangeUpdate::Completed {
        state,
        message: "Done".into(),
    });
    for (mut args, seq) in [
        (json!({"condition":"exchange_opened"}), 3),
        (json!({"condition":"exchange_offer_changed"}), 4),
        (
            json!({"condition":"exchange_offer_changed","party":"other"}),
            5,
        ),
        (json!({"condition":"exchange_accepted","party":"other"}), 6),
        (json!({"condition":"exchange_completed"}), 7),
    ] {
        args["partner"] = json!("ZILO");
        args["exchange_id"] = json!(1234);
        let data = during(args, events.clone()).await;
        assert_eq!(data["observation"]["event_sequence"], seq, "{data}");
        assert_eq!(data["exchange"]["id"], 1234);
        match seq {
            3 => assert_eq!(data["exchange"]["local"]["items"], json!([])),
            4 => {
                assert_eq!(data["party"], "local");
                assert_eq!(data["item"]["name"], "Wine");
                assert_eq!(data["exchange"]["other"]["gold"], 0);
            }
            5 => assert_eq!(data["gold"], 5),
            6 => {
                assert_eq!(data["party"], "other");
                assert_eq!(data["exchange"]["local"]["accepted"], false);
            }
            _ => {
                assert_eq!(data["message"], "Done");
                assert_eq!(data["exchange"]["local"]["accepted"], true);
            }
        }
    }
}

#[tokio::test]
async fn cancellation_is_distinct_from_completion_and_filtered_by_exchange_and_partner() {
    let state = exchange_snapshot().exchange.unwrap();
    let cancelled = |id, partner: &str| ExchangeUpdate::Cancelled {
        state: ModelExchangeState {
            id,
            partner: partner.into(),
            ..state.clone()
        },
        message: "Cancelled".into(),
    };
    let data = during(
        json!({"condition":"exchange_cancelled","exchange_id":1234,"partner":"zilo"}),
        vec![
            cancelled(999, "ZiLo"),
            cancelled(1234, "Bramble"),
            ExchangeUpdate::Completed {
                state: state.clone(),
                message: "Done".into(),
            },
            cancelled(1234, "ZiLo"),
        ],
    )
    .await;
    assert_eq!(data["observation"]["event_sequence"], 6, "{data}");
    assert_eq!(data["message"], "Cancelled");
    assert_eq!(data["exchange"]["local"]["items"][0]["quantity"], 2);
}
