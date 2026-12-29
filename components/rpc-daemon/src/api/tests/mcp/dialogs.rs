use super::*;
use crate::commands::SnapshotFreshness;
use darpc_protocol::DialogText;

async fn routed(
    snapshot: ModelClientSnapshot,
    name: &str,
    args: Value,
    refresh: Option<SnapshotFreshness>,
    expected: Option<CommandKind>,
) -> Value {
    let (sender, receiver) = mpsc::sync_channel(1);
    let (events, _events) = mpsc::channel();
    let (_, registry) = state_and_registry_with_snapshot(snapshot.clone());
    let state = ApiState::new(registry.snapshot(), Arc::new(FakeLifecycle), events);
    let app = enabled(state.with_command_sender(sender));
    let worker = std::thread::spawn(move || {
        let receive = || {
            let call = receiver.recv_timeout(Duration::from_secs(3)).unwrap();
            assert_eq!(call.pid, 42);
            assert_eq!(call.identity, RegistryClientIdentity::from_hello(hello()));
            call
        };
        if let Some(freshness) = refresh {
            let call = receive();
            assert_eq!(call.operation, ClientOperation::Snapshot(freshness));
            call.reply
                .send(CommandReply::Snapshot(Box::new(snapshot)))
                .unwrap();
        }
        if let Some(kind) = expected {
            let call = receive();
            assert!(matches!(call.operation,
                ClientOperation::Command(CommandOperation::Submit { kind: actual, .. })
                if actual == kind
            ));
            call.reply
                .send(CommandReply::Result(CommandResult::Status(CommandStatus {
                    command_id: 13,
                    kind,
                    state: CommandState::Accepted,
                    enqueued_tick_ms: 10,
                    deadline_tick_ms: 1010,
                    started_tick_ms: None,
                    completed_tick_ms: None,
                    execution_us: None,
                    main_thread_id: None,
                    failure: None,
                })))
                .unwrap();
        }
        receiver
    });
    let result = call(&app, name, args).await;
    assert!(worker.join().unwrap().try_recv().is_err());
    if expected.is_some() {
        assert_eq!(result["structuredContent"]["state"], "accepted", "{result}");
        assert_eq!(result["structuredContent"]["command_id"], 13);
    }
    result["structuredContent"].clone()
}

#[tokio::test]
async fn interact_resolves_only_visible_mundanes_by_name_or_numeric_id() {
    for target in [json!("iNNkeeper"), json!(3)] {
        routed(
            game_snapshot(),
            "interact",
            json!({"client":"silo","target":target}),
            None,
            Some(CommandKind::Interact(3.try_into().unwrap())),
        )
        .await;
    }
    let app = enabled(state());
    for target in [json!(1), json!(2), json!(4), json!("Missing")] {
        let reply = call(&app, "interact", json!({"client":"42","target":target})).await;
        assert_eq!(
            reply["structuredContent"]["error"]["code"],
            "invalid_dialog_action"
        );
    }
}

#[tokio::test]
async fn respond_routes_choices_navigation_text_and_original_item_indexes() {
    let mut previous = game_snapshot();
    previous.dialog.as_mut().unwrap().navigation.previous = true;
    let mut pending = game_snapshot();
    pending.dialog.as_mut().unwrap().response_pending = true;
    let mut items = game_snapshot();
    items.dialog.as_mut().unwrap().interaction =
        ModelDialogInteraction::Items(vec![darpc_model::DialogItem {
            index: 299,
            sprite: 1,
            color: 0,
            name: None,
            description: None,
            value: None,
            available_quantity: Some(3),
        }]);
    for (snapshot, mut args, action) in [
        (
            game_snapshot(),
            json!({"action":"select","index":0}),
            DialogAction::Select {
                index: 0,
                quantity: 1,
            },
        ),
        (
            items,
            json!({"action":"select","index":299,"quantity":3}),
            DialogAction::Select {
                index: 299,
                quantity: 3,
            },
        ),
        (
            game_snapshot(),
            json!({"action":"next"}),
            DialogAction::Next,
        ),
        (
            previous,
            json!({"action":"previous"}),
            DialogAction::Previous,
        ),
        (pending, json!({"action":"close"}), DialogAction::Close),
        (
            prompt(),
            json!({"action":"input","input":"123"}),
            DialogAction::Input(DialogText::new("123").unwrap()),
        ),
    ] {
        args["client"] = json!("42");
        args["revision"] = json!(7);
        routed(
            snapshot,
            "respond_dialog",
            args,
            None,
            Some(CommandKind::Dialog(DialogCommand {
                revision: 7,
                action,
            })),
        )
        .await;
    }
}

fn prompt() -> ModelClientSnapshot {
    let mut snapshot = game_snapshot();
    snapshot.dialog.as_mut().unwrap().interaction =
        ModelDialogInteraction::Input(darpc_model::DialogInput {
            prolog: None,
            maximum_bytes: 3,
            epilog: None,
        });
    snapshot
}

#[tokio::test]
async fn invalid_dialog_actions_never_reach_the_client() {
    let mut pending = game_snapshot();
    pending.dialog.as_mut().unwrap().response_pending = true;
    let mut protected = game_snapshot();
    protected.dialog.as_mut().unwrap().interaction = ModelDialogInteraction::Protected;
    let mut closed = game_snapshot();
    closed.dialog = None;
    for (snapshot, mut args, code) in [
        (closed, json!({"action":"next"}), "dialog_unavailable"),
        (
            game_snapshot(),
            json!({"action":"next","revision":6}),
            "stale_dialog",
        ),
        (pending, json!({"action":"next"}), "dialog_pending"),
        (
            game_snapshot(),
            json!({"action":"previous"}),
            "invalid_dialog_action",
        ),
        (
            game_snapshot(),
            json!({"action":"select","index":1}),
            "invalid_dialog_action",
        ),
        (
            protected,
            json!({"action":"input","input":"abc"}),
            "invalid_dialog_action",
        ),
        (
            prompt(),
            json!({"action":"input","input":"1234"}),
            "invalid_dialog_action",
        ),
        (
            prompt(),
            json!({"action":"input","input":"é"}),
            "invalid_dialog_action",
        ),
    ] {
        args["client"] = json!("42");
        if args.get("revision").is_none() {
            args["revision"] = json!(7);
        }
        let reply = call(
            &enabled(state_with_snapshot(snapshot)),
            "respond_dialog",
            args,
        )
        .await;
        assert_eq!(reply["isError"], true);
        assert_eq!(reply["structuredContent"]["error"]["code"], code, "{reply}");
    }
}

#[tokio::test]
async fn rejects_missing_or_mixed_response_fields_before_submitting() {
    let (sender, receiver) = mpsc::sync_channel(1);
    let app = enabled(state().with_command_sender(sender));
    for args in [
        json!({"action":"close"}),
        json!({"revision":0,"action":"close"}),
        json!({"revision":7,"action":"select"}),
        json!({"revision":7,"action":"select","index":0,"quantity":0}),
        json!({"revision":7,"action":"close","index":0}),
        json!({"revision":7,"action":"input","input":"a","quantity":1}),
        json!({"revision":7,"action":"select","index":0,"input":"a"}),
        json!({"revision":7,"action":"other"}),
    ] {
        let mut arguments = args.clone();
        arguments["client"] = json!("42");
        let reply = rpc(
            &app,
            "tools/call",
            json!({"name":"respond_dialog","arguments":arguments}),
        )
        .await;
        assert!(
            reply["error"].is_object() || reply["result"]["isError"] == true,
            "{args}: {reply}"
        );
        assert!(receiver.try_recv().is_err(), "{args}");
    }
}

#[tokio::test]
async fn message_dialogs_read_recent_state_and_recheck_fresh_state_before_dismissal() {
    let mut snapshot = game_snapshot();
    snapshot.message_dialogs = ModelMessageDialogsState {
        revision: 12,
        dialogs: vec![ModelMessageDialog {
            id: 5,
            text: Some("You sense something.".into()),
            truncated: false,
        }],
    };
    let data = routed(
        snapshot.clone(),
        "get_message_dialogs",
        json!({"client":"42"}),
        Some(SnapshotFreshness::Recent),
        None,
    )
    .await;
    assert_eq!(data["state"]["dialogs"][0]["id"], 5);
    assert_eq!(data["state"]["revision"], 12);
    for (revision, id, code) in [
        (11, 5, "stale_message_dialogs"),
        (12, 6, "invalid_message_dialog"),
    ] {
        let data = routed(
            snapshot.clone(),
            "dismiss_dialog",
            json!({"client":"42","revision":revision,"id":id}),
            Some(SnapshotFreshness::Fresh),
            None,
        )
        .await;
        assert_eq!(data["error"]["code"], code);
    }
    routed(
        snapshot,
        "dismiss_dialog",
        json!({"client":"42","revision":12,"id":5}),
        Some(SnapshotFreshness::Fresh),
        Some(CommandKind::DismissMessageDialog(MessageDialogCommand {
            revision: 12,
            id: 5,
        })),
    )
    .await;
}
