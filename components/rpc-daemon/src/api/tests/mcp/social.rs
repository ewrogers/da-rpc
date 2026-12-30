use super::{
    observations::{batch, subscribed, wait_during},
    *,
};
use darpc_model::{
    ActionUpdate, LegendUpdate, PlayerInspectionChanges, PlayerInspectionTrigger, PlayerUpdate,
    UserState, WhoList, WhoPlayer,
};

fn completed(kind: CommandKind) -> CommandStatus {
    CommandStatus {
        command_id: 9,
        kind,
        state: CommandState::Executed,
        enqueued_tick_ms: 100,
        deadline_tick_ms: 3100,
        started_tick_ms: Some(101),
        completed_tick_ms: Some(120),
        execution_us: Some(2),
        main_thread_id: Some(77),
        failure: None,
    }
}

async fn read_through_client(
    name: &str,
    args: Value,
    expected: CommandKind,
    result: CommandResult,
) -> Value {
    let (_, registry) = state_and_registry();
    let (events, _events) = mpsc::channel();
    let (sender, receiver) = mpsc::sync_channel(1);
    let state = ApiState::new(registry.snapshot(), Arc::new(FakeLifecycle), events)
        .with_command_sender(sender);
    let worker = std::thread::spawn(move || {
        let call = receiver.recv_timeout(Duration::from_secs(4)).unwrap();
        assert_eq!(call.identity, RegistryClientIdentity::from_hello(hello()));
        assert_eq!(
            call.operation,
            ClientOperation::Command(CommandOperation::Submit {
                kind: expected,
                timeout_ms: 3000,
                wait_ms: 1000,
            })
        );
        call.reply.send(CommandReply::Result(result)).unwrap();
        receiver
    });
    let reply = call(&enabled(state), name, args).await;
    assert!(worker.join().unwrap().try_recv().is_err());
    reply["structuredContent"].clone()
}

fn who() -> CommandResult {
    let player = |name: &str, class, state, is_guildmate| WhoPlayer {
        name: name.into(),
        title: String::new(),
        class,
        state,
        is_guildmate,
        color: 3,
        is_master: false,
    };
    CommandResult::Who {
        status: completed(CommandKind::Who),
        list: WhoList {
            world_count: 50,
            country_count: 5,
            players: vec![
                player("Zinnia", CharacterClass::Wizard, UserState::NeedGroup, true),
                player(
                    "Bramble",
                    CharacterClass::Priest,
                    UserState::NeedGroup,
                    false,
                ),
                player("Eidolon", CharacterClass::Rogue, UserState::NeedGroup, true),
                player("Dawn", CharacterClass::Priest, UserState::Awake, true),
                player("Aster", CharacterClass::Priest, UserState::NeedGroup, true),
            ],
        },
    }
}

#[tokio::test]
async fn who_combines_filters_preserving_population_counts_and_server_order() {
    let args = json!({"client":"silo","classes":["priest","wizard"],"states":["need_group"],"guild_only":true});
    let list = read_through_client("get_online_players", args, CommandKind::Who, who()).await;
    assert_eq!(list["world_count"], 50);
    assert_eq!(list["country_count"], 5);
    assert_eq!(list["players"].as_array().unwrap().len(), 2);
    assert_eq!(list["players"][0]["name"], "Zinnia");
    assert_eq!(list["players"][1]["name"], "Aster");
    let list = read_through_client(
        "get_online_players",
        json!({"client":"42","name":"eiDOLon"}),
        CommandKind::Who,
        who(),
    )
    .await;
    assert_eq!(list["players"].as_array().unwrap().len(), 1);
    assert_eq!(list["players"][0]["name"], "Eidolon");
    let list = read_through_client(
        "get_online_players",
        json!({"client":"42","name":"Eid"}),
        CommandKind::Who,
        who(),
    )
    .await;
    assert_eq!(list["players"], json!([]));
}

fn player(hidden: bool, inspected: bool) -> ModelWorldObject {
    ModelWorldObject::Player {
        id: 1,
        name: Some("Eidolon".into()),
        x: 10,
        y: 20,
        direction: ModelDirection::North,
        is_hidden: hidden,
        visual: None,
        profile: inspected.then(|| Box::new(player_profile())),
    }
}

#[tokio::test]
async fn inspection_refreshes_a_player_by_name_or_id_and_rejects_missing_or_ambiguous_targets() {
    let kind = CommandKind::InspectPlayer(1.try_into().unwrap());
    for target in [json!("eidolon"), json!(1)] {
        let result = read_through_client(
            "inspect_player",
            json!({"client":"42","target":target}),
            kind,
            CommandResult::Player {
                status: completed(kind),
                player: Box::new(player(false, true)),
            },
        )
        .await;
        assert_eq!(result["id"], 1);
        assert_eq!(result["profile"]["identity"]["guild"], "Guild");
        assert_eq!(result["profile"]["inspected_tick_ms"], 120);
        assert_eq!(result["profile"]["equipment"][0]["slot"], "necklace");
    }
    let missing = read_through_client(
        "inspect_player",
        json!({"client":"42","target":1}),
        kind,
        CommandResult::Player {
            status: completed(kind),
            player: Box::new(player(false, false)),
        },
    )
    .await;
    assert_eq!(missing["error"]["code"], "command_unavailable");
    for target in [json!(3), json!("Innkeeper"), json!("absent")] {
        let data = routed(
            game_snapshot(),
            "inspect_player",
            json!({"client":"42","target":target}),
            None,
            None,
        )
        .await;
        assert_eq!(data["error"]["code"], "visible_player_not_found");
    }
    let mut duplicate = player(false, false);
    if let ModelWorldObject::Player { id, .. } = &mut duplicate {
        *id = 5;
    }
    let mut snapshot = game_snapshot();
    snapshot.objects.as_mut().unwrap().push(duplicate);
    for (name, args) in [
        ("inspect_player", json!({"client":"42","target":"EIDOLON"})),
        (
            "wait_for",
            json!({"client":"42","condition":"player_in_view","name":"eidolon","timeout_ms":100}),
        ),
    ] {
        let result = routed(snapshot.clone(), name, args, None, None).await;
        assert_eq!(result["error"]["code"], "ambiguous_visible_player");
    }
}

fn mark(tag: &str, text: &str) -> ModelLegendMark {
    ModelLegendMark {
        tag: tag.into(),
        text: text.into(),
        color: 7,
        icon: ModelLegendIcon::Wizard,
    }
}

#[tokio::test]
async fn legend_refresh_returns_the_server_marks_and_propagates_timeout() {
    let reply = CommandResult::Legend {
        status: completed(CommandKind::Legend),
        marks: vec![mark("Quest", "Found a grove")],
    };
    let args = json!({"client":"42"});
    let data = read_through_client("get_legend", args.clone(), CommandKind::Legend, reply).await;
    assert_eq!(data["received_tick_ms"], 120);
    assert_eq!(
        data["marks"],
        json!([{"tag":"Quest","text":"Found a grove","icon":"wizard","color":7}])
    );
    let timed = read_through_client(
        "get_legend",
        args,
        CommandKind::Legend,
        CommandResult::NotFound,
    )
    .await;
    assert_eq!(timed["error"]["code"], "legend_timeout");
}

#[tokio::test]
async fn message_channels_send_one_typed_command_without_echoing_content() {
    let text = "Meeting point";
    let content = MessageContent::new(text).unwrap();
    for (channel, message) in [
        ("say", MessageCommand::Say(content)),
        ("shout", MessageCommand::Shout(content)),
        ("guild", MessageCommand::Guild(content)),
        ("group", MessageCommand::Group(content)),
        (
            "whisper",
            MessageCommand::Whisper {
                recipient: MessageRecipient::new("Eidolon").unwrap(),
                content,
            },
        ),
    ] {
        let mut args = json!({"client":"42","channel":channel,"content":text});
        if channel == "whisper" {
            args["recipient"] = json!("Eidolon");
        }
        let status = routed(
            game_snapshot(),
            "send_message",
            args,
            None,
            Some(CommandKind::Message(message)),
        )
        .await;
        assert_eq!(status["kind"], "message");
        assert!(!status.to_string().contains(text));
        assert!(!status.to_string().contains("Eidolon"));
    }
}

#[tokio::test]
async fn who_waits_require_a_complete_reply_and_report_the_sample_tick() {
    let online =
        json!({"client":"42","condition":"player_online","name":"ASTer","state":"need_group"});
    let result = read_through_client("wait_for", online, CommandKind::Who, who()).await;
    assert_eq!(result["name"], "Aster");
    assert_eq!(result["state"], "need_group");
    assert_eq!(result["received_tick_ms"], 120);
    assert_eq!(result["observation"]["event_sequence"], 2);
    let offline = json!({"client":"42","condition":"player_offline","name":"Ast"});
    let result = read_through_client("wait_for", offline.clone(), CommandKind::Who, who()).await;
    assert_eq!(result["condition"], "player_offline");
    assert_eq!(result["name"], "Ast");
    let mut incomplete = who();
    if let CommandResult::Who { list, .. } = &mut incomplete {
        list.country_count += 1;
    }
    for (reply, code) in [
        (incomplete, "invalid_who_list"),
        (CommandResult::NotFound, "who_timeout"),
    ] {
        let result =
            read_through_client("wait_for", offline.clone(), CommandKind::Who, reply).await;
        assert_eq!(result["error"]["code"], code);
    }
}

#[tokio::test]
async fn who_waits_share_each_poll_and_require_a_real_change_to_the_requested_state() {
    let (_, registry) = state_and_registry();
    let (events, _events) = mpsc::channel();
    let (sender, receiver) = mpsc::sync_channel(2);
    let state = ApiState::new(registry.snapshot(), Arc::new(FakeLifecycle), events)
        .with_command_sender(sender);
    let app = enabled(state.clone());
    let args = |condition| json!({"client":"42","condition":condition,"name":"aster","state":"awake","timeout_ms":5000});
    let (changed, online, ()) = tokio::join!(
        call(&app, "wait_for", args("player_status_changed")),
        call(&app, "wait_for", args("player_online")),
        async {
            subscribed(&state, 2).await;
            for new_state in [UserState::NeedGroup, UserState::Awake] {
                let request = tokio::time::timeout(Duration::from_secs(4), async {
                    loop {
                        if let Ok(call) = receiver.try_recv() {
                            break call;
                        }
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                })
                .await
                .unwrap();
                assert!(matches!(
                    request.operation,
                    ClientOperation::Command(CommandOperation::Submit {
                        kind: CommandKind::Who,
                        ..
                    })
                ));
                let mut result = who();
                if let CommandResult::Who { list, .. } = &mut result {
                    list.players[4].state = new_state;
                }
                request.reply.send(CommandReply::Result(result)).unwrap();
            }
        }
    );
    assert_eq!(
        changed["structuredContent"]["previous_state"], "need_group",
        "{changed}"
    );
    for reply in [changed, online] {
        assert_eq!(reply["structuredContent"]["state"], "awake");
        assert_eq!(reply["structuredContent"]["name"], "Aster");
        assert!(reply["structuredContent"]["elapsed_ms"].as_u64().unwrap() >= 2000);
    }
    assert!(receiver.try_recv().is_err());
    assert_eq!(state.observations.receiver_count(), 0);
}

#[tokio::test]
async fn emotes_share_client_codes_and_wait_for_the_first_matching_outgoing_request() {
    let emote = |code| StateUpdate::Action(ActionUpdate::Emoted { code });
    for (mut args, code, name) in [
        (json!({"name":"WAVE"}), 13, json!("wave")),
        (json!({"code":0}), 0, json!("smile")),
        (json!({"code":14}), 14, Value::Null),
    ] {
        args["client"] = json!("42");
        routed(
            game_snapshot(),
            "emote",
            args.clone(),
            None,
            Some(CommandKind::Emote(code)),
        )
        .await;
        args["condition"] = json!("emote_requested");
        args["timeout_ms"] = json!(500);
        let data = wait_during(args, vec![batch(vec![emote(1), emote(code), emote(2)])]).await;
        assert_eq!(data["code"], code);
        assert_eq!(data["name"], name);
        assert_eq!(data["observation"]["event_sequence"], 4);
    }
    let legacy = wait_during(
        json!({"client":"42","condition":"emoted","timeout_ms":500}),
        vec![batch(vec![emote(3)])],
    )
    .await;
    assert_eq!(legacy["condition"], "emoted");
    let any = json!({"client":"42","condition":"emote_requested","timeout_ms":500});
    let reply = wait_during(any, vec![batch(vec![emote(3), emote(13)])]).await;
    assert_eq!(reply["name"], "wink");
}

#[tokio::test]
async fn malformed_social_tools_and_filters_do_not_dispatch() {
    let (sender, receiver) = mpsc::sync_channel(1);
    let app = enabled(state().with_command_sender(sender));
    for (name, mut args) in [
        ("get_online_players", json!({"states":[]})),
        ("get_online_players", json!({"classes":[]})),
        ("get_online_players", json!({"name":" "})),
        ("get_online_players", json!({"classes":["bard"]})),
        ("get_online_players", json!({"name":"a".repeat(25)})),
        ("get_online_players", json!({"state":"awake"})),
        ("emote", json!({})),
        ("emote", json!({"name":"wave","code":13})),
        ("emote", json!({"code":11})),
        ("emote", json!({"name":"invented"})),
        ("wait_for", json!({"condition":"emote_requested","code":36})),
        (
            "wait_for",
            json!({"condition":"emote_requested","name":"wave","code":13}),
        ),
        (
            "wait_for",
            json!({"condition":"emote_requested","name":"invented"}),
        ),
        ("wait_for", json!({"condition":"player_online","name":" "})),
        (
            "wait_for",
            json!({"condition":"player_online","name":"Silo","state":"missing"}),
        ),
        (
            "wait_for",
            json!({"condition":"player_offline","name":"Silo","state":"awake"}),
        ),
        (
            "wait_for",
            json!({"condition":"player_status_changed","name":"a".repeat(25)}),
        ),
        (
            "wait_for",
            json!({"condition":"message_received","channel":"whisper","channels":["shout"]}),
        ),
        (
            "wait_for",
            json!({"condition":"message_received","channels":[]}),
        ),
        (
            "wait_for",
            json!({"condition":"message_received","channels":vec!["say";8]}),
        ),
        (
            "wait_for",
            json!({"condition":"message_received","channels":["group","internal"]}),
        ),
        ("get_legend", json!({"target":"Eidolon"})),
        ("inspect_player", json!({"target":" "})),
        ("inspect_player", json!({"target":0})),
        ("send_message", json!({"content":"hello"})),
        (
            "send_message",
            json!({"channel":"system","content":"hello"}),
        ),
        (
            "send_message",
            json!({"channel":"internal","content":"hello"}),
        ),
        ("send_message", json!({"channel":"say","content":""})),
        ("send_message", json!({"channel":"say","content":"é"})),
        (
            "send_message",
            json!({"channel":"say","content":"a".repeat(101)}),
        ),
        (
            "send_message",
            json!({"channel":"say","content":"hi","recipient":"Eidolon"}),
        ),
        ("send_message", json!({"channel":"whisper","content":"hi"})),
        (
            "send_message",
            json!({"channel":"whisper","content":"hi","recipient":"!!"}),
        ),
        (
            "send_message",
            json!({"channel":"whisper","content":"hi","recipient":"a b"}),
        ),
        (
            "send_message",
            json!({"channel":"whisper","content":"hi","recipient":"a".repeat(16)}),
        ),
        (
            "send_message",
            json!({"channel":"say","content":"hi","unknown":true}),
        ),
        ("wait_for", json!({"condition":"player_in_view","name":" "})),
        (
            "wait_for",
            json!({"condition":"player_profile_available","name":"a".repeat(64)}),
        ),
        (
            "wait_for",
            json!({"condition":"legend_mark_changed","tag":" "}),
        ),
        (
            "wait_for",
            json!({"condition":"legend_mark_added","tag":"é".repeat(128)}),
        ),
        (
            "wait_for",
            json!({"condition":"legend_mark_removed","name":"Quest"}),
        ),
        (
            "wait_for",
            json!({"condition":"message_received","sender":" "}),
        ),
        (
            "wait_for",
            json!({"condition":"message_received","sender":"a".repeat(16)}),
        ),
    ] {
        args["client"] = json!("42");
        if name == "wait_for" {
            args["timeout_ms"] = json!(50);
        }
        let response = rpc(&app, "tools/call", json!({"name":name,"arguments":args})).await;
        assert!(
            response["error"].is_object() || response["result"]["isError"] == true,
            "{args} {response}"
        );
        assert_ne!(
            response["result"]["structuredContent"]["error"]["code"], "wait_timeout",
            "{args}"
        );
        assert!(receiver.try_recv().is_err(), "{args}");
    }
}

#[tokio::test]
async fn player_visibility_matches_a_tracked_hidden_player_unless_excluded() {
    let mut snapshot = game_snapshot();
    snapshot.objects.as_mut().unwrap()[0] = player(true, true);
    let app = enabled(state_with_snapshot(snapshot));
    for condition in [
        "player_in_view",
        "player_profile_available",
        "player_visible",
        "player_inspected",
    ] {
        let mut args =
            json!({"client":"42","condition":condition,"name":"eiDOLOn","timeout_ms":75});
        let result = call(&app, "wait_for", args.clone()).await;
        let data = &result["structuredContent"];
        assert_eq!(data["object_id"], 1, "{data}");
        assert_eq!(data["name"], "Eidolon");
        assert_eq!(data["is_hidden"], true);
        assert_eq!(data["observation"]["event_sequence"], 2);
        assert_eq!(data["condition"], condition);
        let text: Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(text, *data);
        if matches!(condition, "player_profile_available" | "player_inspected") {
            assert_eq!(data["inspected_tick_ms"], 120);
        }
        args["include_hidden"] = json!(false);
        let result = call(&app, "wait_for", args).await;
        assert_eq!(result["structuredContent"]["error"]["code"], "wait_timeout");
    }
    let data = routed(
        game_snapshot(),
        "wait_for",
        json!({"client":"42","condition":"player_in_view","name":"Innkeeper","timeout_ms":40}),
        None,
        None,
    )
    .await;
    assert_eq!(data["error"]["code"], "wait_timeout");
}

#[tokio::test]
async fn player_waits_follow_an_appearance_and_later_profile_without_requesting_one() {
    let mut appeared = player(false, false);
    if let ModelWorldObject::Player { id, name, .. } = &mut appeared {
        *id = 11;
        *name = Some("Aster".into());
    }
    let mut hidden = appeared.clone();
    if let ModelWorldObject::Player { is_hidden, .. } = &mut hidden {
        *is_hidden = true;
    }
    let visible = json!({
        "client":"42","condition":"player_in_view","name":"Aster","include_hidden":false,"timeout_ms":500
    });
    let data = wait_during(
        visible,
        vec![
            batch(vec![StateUpdate::Object(ObjectUpdate::Appeared(hidden))]),
            observations::replacement(ModelClientSnapshot {
                event_sequence: 4,
                revision: 5,
                objects: Some(vec![appeared]),
                ..game_snapshot()
            }),
        ],
    )
    .await;
    assert_eq!(data["object_id"], 11);
    assert_eq!(data["is_hidden"], false);
    assert_eq!(data["observation"]["event_sequence"], 4);
    let data = wait_during(
        json!({"client":"42","condition":"player_profile_available","name":"Eidolon","timeout_ms":500}),
        vec![batch(vec![StateUpdate::Player(PlayerUpdate {
            player: player(false, true),
            changes: PlayerInspectionChanges::all(),
            trigger: PlayerInspectionTrigger::Appeared,
        })])],
    )
    .await;
    assert_eq!(data["inspected_tick_ms"], 120);
    assert_eq!(data["observation"]["event_sequence"], 3);
}

fn chat(kind: ModelMessageKind, sender: Option<&str>, text: &str) -> StateUpdate {
    StateUpdate::Message(ModelClientMessage {
        kind,
        sender: sender.map(str::to_owned),
        sender_id: None,
        sender_type: None,
        recipient: Some("Eidolon".into()),
        text: text.into(),
    })
}

#[tokio::test]
async fn one_social_wait_matches_each_chat_channel_in_arrival_order() {
    for (channel, kind) in [
        ("say", ModelMessageKind::Say),
        ("shout", ModelMessageKind::Shout),
        ("whisper", ModelMessageKind::Whisper),
        ("group", ModelMessageKind::Group),
        ("guild", ModelMessageKind::Guild),
    ] {
        let args = json!({"client":"42","condition":"message_received","timeout_ms":500,
            "channels":["say","shout","whisper","group","guild"],"sender":"aster","contains":"READY"});
        let data = wait_during(
            args,
            vec![batch(vec![
                chat(ModelMessageKind::World, Some("Aster"), "ready"),
                chat(kind, Some("Other"), "ready"),
                chat(kind, Some("Aster"), "later"),
                chat(kind, Some("Aster"), "ready now"),
                chat(ModelMessageKind::Say, Some("Aster"), "ready too"),
            ])],
        )
        .await;
        assert_eq!(data["message"]["channel"], channel, "{data}");
        assert_eq!(data["message"]["text"], "ready now");
        assert_eq!(data["observation"]["event_sequence"], 6);
    }
}

#[tokio::test]
async fn sender_filter_requires_the_exact_observed_sender_channel_and_message_text() {
    let whisper = ModelMessageKind::Whisper;
    let data=wait_during(
        json!({"client":"42","condition":"message_received","channel":"whisper","sender":"eiDOLOn","contains":"READY","timeout_ms":500}),
        vec![batch(vec![
            chat(whisper,None,"Eidolon: ready"),
            chat(whisper,Some("EidolonX"),"ready"),
            chat(ModelMessageKind::Group,Some("Eidolon"),"ready"),
            chat(whisper,Some("Eidolon"),"later"),
            chat(whisper,Some("Eidolon"),"I'm ready"),
            chat(whisper,Some("Eidolon"),"also ready"),
        ])],
    ).await;
    assert_eq!(data["message"]["sender"], "Eidolon");
    assert_eq!(data["message"]["text"], "I'm ready");
    assert_eq!(data["observation"]["event_sequence"], 7);
}

#[tokio::test]
async fn legend_waits_select_ordered_changes_even_when_a_mark_is_removed_in_the_same_batch() {
    let old = mark("Quest", "Started");
    let new = mark("Victory", "Finished");
    let updates = [
        LegendUpdate::MarkAdded {
            mark: mark("Other", "No match"),
        },
        LegendUpdate::MarkAdded { mark: old.clone() },
        LegendUpdate::MarkChanged {
            previous: old,
            current: new.clone(),
        },
        LegendUpdate::MarkRemoved { mark: new },
    ];
    for (condition, tag, sequence) in [
        ("legend_mark_added", "quest", 4),
        ("legend_mark_changed", "Quest", 5),
        ("legend_mark_changed", "victory", 5),
        ("legend_mark_removed", "Victory", 6),
    ] {
        let data = wait_during(
            json!({"client":"42","condition":condition,"tag":tag,"timeout_ms":500}),
            vec![batch(
                updates.iter().cloned().map(StateUpdate::Legend).collect(),
            )],
        )
        .await;
        assert_eq!(data["observation"]["event_sequence"], sequence, "{data}");
        match sequence {
            4 => assert_eq!(data["mark"]["text"], "Started"),
            5 => {
                assert_eq!(data["previous"]["tag"], "Quest");
                assert_eq!(data["current"]["tag"], "Victory");
            }
            _ => assert_eq!(data["mark"]["text"], "Finished"),
        }
    }
}

#[tokio::test]
async fn concurrent_legend_waits_share_a_self_look_and_require_a_committed_change() {
    let (_, mut registry) = state_and_registry();
    let (events, _events) = mpsc::channel();
    let (sender, receiver) = mpsc::sync_channel(2);
    let state = ApiState::new(registry.snapshot(), Arc::new(FakeLifecycle), events)
        .with_command_sender(sender);
    let app = enabled(state.clone());
    let args = json!({"client":"42","condition":"legend_mark_added","timeout_ms":5000});
    let (first, second, ()) = tokio::join!(
        call(&app, "wait_for", args.clone()),
        call(&app, "wait_for", args),
        async {
            subscribed(&state, 2).await;
            let request = tokio::time::timeout(Duration::from_secs(4), async {
                loop {
                    if let Ok(call) = receiver.try_recv() {
                        break call;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            assert_eq!(
                request.identity,
                RegistryClientIdentity::from_hello(hello())
            );
            assert!(matches!(
                request.operation,
                ClientOperation::Command(CommandOperation::Submit {
                    kind: CommandKind::Legend,
                    ..
                })
            ));
            let mark = mark("Quest", "Done");
            request
                .reply
                .send(CommandReply::Result(CommandResult::Legend {
                    status: completed(CommandKind::Legend),
                    marks: vec![mark.clone()],
                }))
                .unwrap();
            tokio::time::sleep(Duration::from_millis(40)).await;
            assert!(receiver.try_recv().is_err());
            assert_eq!(state.observations.receiver_count(), 2);
            commit_change(
                &state,
                &mut registry,
                batch(vec![StateUpdate::Legend(LegendUpdate::MarkAdded { mark })]),
            );
        },
    );
    for result in [first, second] {
        assert_eq!(result["structuredContent"]["mark"]["text"], "Done");
    }
    assert_eq!(state.observations.receiver_count(), 0);
    assert_eq!(state.published_events.receiver_count(), 0);
}
