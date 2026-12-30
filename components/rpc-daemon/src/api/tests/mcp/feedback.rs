use super::{
    observations::{batch, wait_during},
    *,
};
use darpc_model::{LookResult, LookResultTarget};
use darpc_protocol::LookTarget;

fn message(kind: ModelMessageKind, text: &str) -> StateUpdate {
    StateUpdate::Message(ModelClientMessage {
        kind,
        sender_id: None,
        sender_type: None,
        sender: None,
        recipient: None,
        text: text.into(),
    })
}

#[tokio::test]
async fn history_defaults_to_system_only_and_pages_explicit_channels_newest_first() {
    let (state, mut registry) = state_and_registry();
    commit_change(
        &state,
        &mut registry,
        batch(vec![
            message(ModelMessageKind::System, "first"),
            message(ModelMessageKind::Whisper, "private"),
            message(ModelMessageKind::Say, "local"),
            message(ModelMessageKind::System, "last"),
        ]),
    );
    let app = enabled(state);
    let result = call(&app, "get_messages", json!({"client":"silo"})).await;
    let messages = &result["structuredContent"]["messages"];
    assert_eq!(messages.as_array().unwrap().len(), 2);
    assert_eq!(messages[0]["text"], "last");
    assert_eq!(messages[1]["text"], "first");
    assert!(!result.to_string().contains("private"));
    let filtered = call(
        &app,
        "get_messages",
        json!({"client":"42","channels":["say","whisper"],"skip":1,"count":1}),
    )
    .await;
    assert_eq!(
        filtered["structuredContent"]["messages"][0]["text"],
        "private"
    );
    let newer = call(
        &app,
        "get_messages",
        json!({"client":"42","since":messages[0]["timestamp"]}),
    )
    .await;
    assert_eq!(newer["structuredContent"]["messages"], json!([]));
    let wait = call(
        &app,
        "wait_for",
        json!({"client":"42","condition":"message_received","timeout_ms":20}),
    )
    .await;
    assert_eq!(wait["structuredContent"]["error"]["code"], "wait_timeout");
}

#[tokio::test]
async fn message_wait_filters_channel_and_literal_text_within_one_commit() {
    let data = wait_during(
        json!({"client":"42","condition":"message_received","contains":"A.B","timeout_ms":500}),
        vec![batch(vec![
            message(ModelMessageKind::Whisper, "a.b"),
            message(ModelMessageKind::System, "axb"),
            message(ModelMessageKind::System, "prefix a.B suffix"),
            message(ModelMessageKind::System, "a.b"),
        ])],
    )
    .await;
    assert_eq!(data["message"]["text"], "prefix a.B suffix", "{data}");
    assert_eq!(data["message"]["channel"], "system");
    assert_eq!(data["observation"]["event_sequence"], 5);
    let data = wait_during(
        json!({"client":"42","condition":"message_received","channel":"say","timeout_ms":500}),
        vec![batch(vec![message(ModelMessageKind::Say, "hello")])],
    )
    .await;
    assert_eq!(data["message"]["text"], "hello");
}

#[tokio::test]
async fn bad_feedback_filters_and_partial_coordinates_are_rejected() {
    let (sender, receiver) = mpsc::sync_channel(1);
    let app = enabled(state().with_command_sender(sender));
    for (name, mut args) in [
        ("get_messages", json!({"count":101})),
        ("get_messages", json!({"count":0})),
        ("get_messages", json!({"channels":[]})),
        ("get_messages", json!({"channels":["internal"]})),
        ("get_messages", json!({"channels":["chant"]})),
        ("get_messages", json!({"since":"yesterday"})),
        (
            "wait_for",
            json!({"condition":"message_received","channel":"nonsense"}),
        ),
        (
            "wait_for",
            json!({"condition":"message_received","contains":" "}),
        ),
        (
            "wait_for",
            json!({"condition":"message_received","contains":"a".repeat(257)}),
        ),
        ("look_at_tile", json!({"x":0})),
        ("look_at_tile", json!({"y":0})),
        ("look_at_tile", json!({"x":-1,"y":0})),
        ("look_at_tile", json!({"x":0,"y":80})),
    ] {
        args["client"] = json!("42");
        let reply = rpc(&app, "tools/call", json!({"name":name,"arguments":args})).await;
        assert!(
            reply["error"].is_object() || reply["result"]["isError"] == true,
            "{args}: {reply}"
        );
        assert!(receiver.try_recv().is_err());
    }
}

async fn look_with_reply(args: Value, target: LookTarget, change: ConnectionEvent) -> Value {
    let (_, mut registry) = state_and_registry();
    let (events, _events) = mpsc::channel();
    let (sender, receiver) = mpsc::sync_channel(1);
    let state = ApiState::new(registry.snapshot(), Arc::new(FakeLifecycle), events)
        .with_command_sender(sender);
    let app = enabled(state.clone());
    let (reply, ()) = tokio::join!(call(&app, "look_at_tile", args), async {
        let request = tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                if let Ok(request) = receiver.try_recv() {
                    break request;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let kind = CommandKind::Look(target);
        assert_eq!(
            request.identity,
            RegistryClientIdentity::from_hello(hello())
        );
        assert!(
            matches!(request.operation,ClientOperation::Command(CommandOperation::Submit{kind:actual,..}) if actual==kind)
        );
        // Make the result available before the accepted status reaches the tool.
        commit_change(&state, &mut registry, change);
        request.reply.send(accepted(kind)).unwrap();
    });
    assert_eq!(state.published_events.receiver_count(), 0);
    assert!(receiver.try_recv().is_err());
    reply
}

#[tokio::test]
async fn look_at_waits_for_the_matching_command_and_preserves_tile_and_empty_replies() {
    for (args, target, response, text, kind) in [
        (
            json!({"client":"silo"}),
            LookTarget::Ahead,
            LookResultTarget::Ahead { x: 11, y: 23 },
            "",
            "ahead",
        ),
        (
            json!({"client":"42","x":0,"y":79}),
            LookTarget::Tile { x: 0, y: 79 },
            LookResultTarget::Tile { x: 0, y: 79 },
            "one\ttwo",
            "tile",
        ),
    ] {
        let event = |command_id, text: &str| {
            StateUpdate::Look(LookResult {
                command_id,
                target: response,
                text: text.into(),
            })
        };
        let reply = look_with_reply(
            args,
            target,
            batch(vec![event(12, "wrong"), event(13, text)]),
        )
        .await;
        let data = &reply["structuredContent"];
        assert_eq!(data["command_id"], 13, "{reply}");
        assert_eq!(data["text"], text);
        assert_eq!(data["target"]["kind"], kind);
        assert_eq!(data["observation"]["event_sequence"], 4);
    }
}

#[tokio::test]
async fn disconnected_look_returns_the_command_for_reconciliation() {
    let reply = look_with_reply(
        json!({"client":"42"}),
        LookTarget::Ahead,
        ConnectionEvent::Disconnected {
            pid: 42,
            identity: Some(RegistryClientIdentity::from_hello(hello())),
            reason: "gone".into(),
        },
    )
    .await;
    assert_eq!(reply["isError"], true);
    assert_eq!(
        reply["structuredContent"]["error"]["code"],
        "wait_interrupted"
    );
    assert_eq!(reply["structuredContent"]["command"]["command_id"], 13);
}
