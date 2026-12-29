use super::*;
use darpc_model::StatusUpdate;

pub(super) fn replacement(snapshot: ModelClientSnapshot) -> ConnectionEvent {
    ConnectionEvent::Snapshot {
        pid: 42,
        identity: RegistryClientIdentity::from_hello(hello()),
        snapshot: Box::new(snapshot),
    }
}

pub(super) fn batch(updates: Vec<StateUpdate>) -> ConnectionEvent {
    ConnectionEvent::StateEvents {
        pid: 42,
        identity: RegistryClientIdentity::from_hello(hello()),
        events: (3..)
            .zip(updates)
            .map(|(sequence, update)| StateEvent {
                sequence,
                revision: sequence + 1,
                tick_ms: 500 + sequence * 10,
                update,
            })
            .collect(),
    }
}

pub(super) async fn subscribed(state: &ApiState, count: usize) {
    tokio::time::timeout(Duration::from_secs(2), async {
        while state.observations.receiver_count() < count {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("wait did not subscribe");
}

pub(super) async fn wait_during(args: Value, changes: Vec<ConnectionEvent>) -> Value {
    let (state, mut registry) = state_and_registry();
    let app = enabled(state.clone());
    let (result, ()) = tokio::join!(call(&app, "wait_for", args), async {
        subscribed(&state, 1).await;
        for change in changes {
            commit_change(&state, &mut registry, change);
        }
    });
    assert_eq!(state.observations.receiver_count(), 0);
    assert_eq!(state.published_events.receiver_count(), 0);
    result["structuredContent"].clone()
}

#[tokio::test]
async fn snapshot_keeps_character_and_ui_without_nearby_objects() {
    let app = enabled(state());
    let args = json!({"client":"silo"});
    let snapshot = call(&app, "get_snapshot", args.clone()).await;
    let data = &snapshot["structuredContent"];
    assert_eq!(data["instance_id"], "ab".repeat(16));
    for name in ["get_character", "get_active_effects", "get_dialog"] {
        let domain = call(&app, name, args.clone()).await;
        for (key, expected) in domain["structuredContent"].as_object().unwrap() {
            assert_eq!(&data[key], expected, "{key}");
        }
    }
    assert_eq!(data["field_map"]["revision"], 11);
    assert_eq!(data["message_dialogs"]["dialogs"], json!([]));
    assert_eq!(data["bulletin_open"], false);
    for excluded in ["objects", "bulletin", "messages", "mail"] {
        assert!(data.get(excluded).is_none());
    }
}

#[tokio::test]
async fn title_screen_does_not_invent_character_or_collection_data() {
    let mut title = game_snapshot();
    title.lifecycle = ClientLifecycle::Title;
    title.character = None;
    title.objects = None;
    title.dialog = None;
    title.active_field_map = None;
    title.planned_route = None;
    let app = enabled(state_with_snapshot(title));
    let snapshot = call(&app, "get_snapshot", json!({"client":"42"})).await;
    let data = &snapshot["structuredContent"];
    assert_eq!(data["lifecycle"], "title");
    assert!(data.get("objects").is_none());
    for key in [
        "character",
        "dialog",
        "map",
        "planned_route",
        "effects",
        "field_map",
    ] {
        assert_eq!(data.get(key), Some(&Value::Null), "{key}");
    }
}

#[tokio::test]
async fn current_conditions_match_without_another_event_or_command() {
    let app = enabled(state());
    for args in [
        json!({"condition":"arrived","x":11,"y":22}),
        json!({"condition":"dialog_opened"}),
        json!({"condition":"health_below","threshold":81}),
        json!({"condition":"health_above","threshold":79}),
        json!({"condition":"mana_below","threshold":61}),
        json!({"condition":"mana_above","threshold":59}),
        json!({"condition":"object_appeared","object_id":3}),
        json!({"condition":"effect_applied","icon":300}),
        json!({"condition":"in_game"}),
    ] {
        let mut request = args.clone();
        request["client"] = json!("SiLo");
        request["timeout_ms"] = json!(100);
        let result = call(&app, "wait_for", request).await;
        let data = &result["structuredContent"];
        assert_eq!(data["condition"], args["condition"], "{result}");
        assert_eq!(data["observation"]["event_sequence"], 2);
        assert_eq!(data["observation"]["instance_id"], "ab".repeat(16));
        assert_eq!(data["observation"]["pid"], 42);
    }
}

#[tokio::test]
async fn dialog_changed_skips_pending_pages_and_handles_close_and_fast_replies() {
    let args = json!({"client":"42","condition":"dialog_changed","revision":7,"timeout_ms":500});
    let mut pending = game_snapshot();
    let dialog = pending.dialog.as_mut().unwrap();
    dialog.response_pending = true;
    dialog.revision = 8;
    let mut next = game_snapshot();
    next.dialog.as_mut().unwrap().revision = 9;
    let data = wait_during(
        args.clone(),
        vec![replacement(pending), replacement(next.clone())],
    )
    .await;
    assert_eq!(data["dialog_revision"], 9, "{data}");
    let app = enabled(state_with_snapshot(next));
    let fast = call(&app, "wait_for", args.clone()).await;
    assert_eq!(fast["structuredContent"]["dialog_revision"], 9);
    let mut closed = game_snapshot();
    closed.dialog = None;
    let data = wait_during(args, vec![replacement(closed)]).await;
    assert_eq!(data["condition"], "dialog_changed");
    assert_eq!(data.get("dialog_revision"), Some(&Value::Null));
}

#[tokio::test]
async fn waiting_for_changes_never_matches_the_initial_state_and_releases_subscriptions() {
    let state = state();
    let app = enabled(state.clone());
    for mut args in [
        json!({"condition":"health_below","threshold":80}),
        json!({"condition":"health_above","threshold":80}),
        json!({"condition":"mana_above","threshold":60}),
        json!({"condition":"mana_below","threshold":60}),
        json!({"condition":"dialog_changed","revision":7}),
        json!({"condition":"inventory_changed"}),
        json!({"condition":"item_quantity","name":"Dark Belt","quantity":2}),
        json!({"condition":"gold_changed"}),
        json!({"condition":"gold_changed","from":99}),
        json!({"condition":"equipment_changed"}),
        json!({"condition":"map_changed"}),
        json!({"condition":"spell_finished"}),
        json!({"condition":"effect_applied"}),
        json!({"condition":"object_appeared"}),
    ] {
        args["client"] = json!("42");
        args["timeout_ms"] = json!(5);
        let result = call(&app, "wait_for", args).await;
        assert_eq!(result["isError"], true);
        assert_eq!(
            result["structuredContent"]["error"]["code"], "wait_timeout",
            "{result}"
        );
        assert_eq!(state.observations.receiver_count(), 0);
        assert_eq!(state.published_events.receiver_count(), 0);
    }
}

#[tokio::test]
async fn health_and_mana_waits_use_the_matching_status_update_and_maximum() {
    for (condition, field, value) in [
        ("health_full", "health", 100),
        ("mana_full", "mana", 70),
        ("health_above", "health", 100),
        ("mana_above", "mana", 70),
        ("health_below", "health", 79),
        ("mana_below", "mana", 59),
    ] {
        let mut args = json!({"client":"42", "condition":condition, "timeout_ms":500});
        let max = format!("max_{field}");
        if !condition.ends_with("_full") {
            args["threshold"] = if field == "health" {
                json!(80)
            } else {
                json!(60)
            };
        }
        let vitals = darpc_model::CurrentVitals {
            health: if field == "health" { value } else { 80 },
            mana: if field == "mana" { value } else { 60 },
        };
        let data = wait_during(
            args,
            vec![batch(vec![StateUpdate::Status(StatusUpdate {
                vitals: Some(vitals),
                ..StatusUpdate::default()
            })])],
        )
        .await;
        assert_eq!(data["condition"], condition, "{data}");
        assert_eq!(data[field], value);
        assert_eq!(data["observation"]["event_sequence"], 3);
        if condition.ends_with("_full") {
            assert_eq!(data[max], value);
        }
    }
}

#[tokio::test]
async fn full_waits_match_immediately_only_with_a_positive_maximum() {
    for filled in [false, true] {
        let mut snapshot = game_snapshot();
        let vitals = &mut snapshot.character.as_mut().unwrap().vitals;
        vitals.health = if filled { vitals.max_health } else { 0 };
        vitals.mana = if filled { vitals.max_mana } else { 0 };
        vitals.max_health = vitals.health;
        vitals.max_mana = vitals.mana;
        let app = enabled(state_with_snapshot(snapshot));
        for condition in ["health_full", "mana_full"] {
            let reply = call(
                &app,
                "wait_for",
                json!({"client":"42","condition":condition,"timeout_ms":20}),
            )
            .await;
            let data = &reply["structuredContent"];
            if filled {
                assert_eq!(data["condition"], condition);
                assert_eq!(data["observation"]["event_sequence"], 2);
            } else {
                assert_eq!(data["error"]["code"], "wait_timeout");
            }
        }
    }
}

#[tokio::test]
async fn arrival_requires_a_stop_on_the_original_map() {
    let args = json!({"client":"42","condition":"arrived","x":12,"y":22});
    let mut moving = game_snapshot();
    let character = moving.character.as_mut().unwrap();
    character.is_walking = true;
    character.location.as_mut().unwrap().x = Some(12);
    moving.revision += 1;
    let mut stopped = moving.clone();
    stopped.character.as_mut().unwrap().is_walking = false;
    stopped.revision += 1;
    let data = wait_during(
        args.clone(),
        vec![replacement(moving), replacement(stopped.clone())],
    )
    .await;
    assert_eq!(data["observation"]["revision"], 5);
    assert_eq!(data["map_id"], 3001);
    stopped
        .character
        .as_mut()
        .unwrap()
        .location
        .as_mut()
        .unwrap()
        .id = 3002;
    let data = wait_during(args, vec![replacement(stopped.clone())]).await;
    assert_eq!(data["error"]["code"], "map_changed");
    let data = wait_during(
        json!({"client":"42","condition":"map_changed"}),
        vec![replacement(stopped)],
    )
    .await;
    assert_eq!(data["previous_map_id"], 3001);
    assert_eq!(data["map_id"], 3002);
}

#[tokio::test]
async fn inventory_change_observes_a_whole_commit_even_if_reverted_immediately() {
    let mut changed = game_snapshot();
    changed
        .character
        .as_mut()
        .unwrap()
        .inventory
        .as_mut()
        .unwrap()
        .clear();
    changed.revision += 1;
    let data = wait_during(
        json!({"client":"42","condition":"inventory_changed"}),
        vec![replacement(changed), replacement(game_snapshot())],
    )
    .await;
    assert_eq!(data["condition"], "inventory_changed");
    assert_eq!(data["observation"]["revision"], 4);
}

#[tokio::test]
async fn unfiltered_appearances_return_the_new_object_or_icon() {
    let mut changed = game_snapshot();
    changed
        .objects
        .as_mut()
        .unwrap()
        .push(ModelWorldObject::Item {
            id: 10,
            x: 1,
            y: 2,
            sprite: 4,
            dye_color: 1,
            z_index: 1,
        });
    changed
        .character
        .as_mut()
        .unwrap()
        .effects
        .as_mut()
        .unwrap()
        .push(ModelEffect {
            icon: 12,
            duration: ModelEffectDuration::Blue,
        });
    let data = wait_during(
        json!({"client":"42","condition":"object_appeared"}),
        vec![replacement(changed.clone())],
    )
    .await;
    assert_eq!(data["object_id"], 10);
    let data = wait_during(
        json!({"client":"42","condition":"effect_applied"}),
        vec![replacement(changed)],
    )
    .await;
    assert_eq!(data["icon"], 12);
}

#[tokio::test]
async fn spell_wait_filters_slots_distinguishes_cancellation_and_omits_arguments() {
    for (slot, outcome, sequence) in [(1, "cast", 3), (7, "cancelled", 4)] {
        let events = batch(vec![
            StateUpdate::Ability(AbilityUpdate::SpellCast {
                slot: 1,
                arguments: ModelSpellCastArguments::Input("test input".into()),
            }),
            StateUpdate::Ability(AbilityUpdate::SpellCancelled {
                slot: 7,
                source: darpc_model::SpellCancellationSource::Client,
            }),
        ]);
        let data = wait_during(
            json!({"client":"42","condition":"spell_finished","slot":slot}),
            vec![events],
        )
        .await;
        assert_eq!(data["slot"], slot, "{data}");
        assert_eq!(data["outcome"], outcome);
        assert_eq!(data["observation"]["event_sequence"], sequence);
        assert!(!data.to_string().contains("test input"));
    }
}

#[tokio::test]
async fn invalid_or_extraneous_condition_fields_are_rejected() {
    let app = enabled(state());
    for mut args in [
        json!({"condition":"arrived","x":11}),
        json!({"condition":"arrived","x":100,"y":0}),
        json!({"condition":"arrived","x":-1,"y":0}),
        json!({"condition":"health_below","threshold":0}),
        json!({"condition":"mana_below","threshold":0}),
        json!({"condition":"mana_above","threshold":-1}),
        json!({"condition":"health_above"}),
        json!({"condition":"health_full","threshold":100}),
        json!({"condition":"mana_full","threshold":70}),
        json!({"condition":"spell_finished","slot":91}),
        json!({"condition":"item_quantity","name":" ","quantity":0}),
        json!({"condition":"item_quantity","name":"Dark Belt"}),
        json!({"condition":"item_quantity","slot":0,"quantity":0}),
        json!({"condition":"item_quantity","slot":60,"quantity":0}),
        json!({"condition":"item_quantity","slot":1,"name":"Dark Belt","quantity":3}),
        json!({"condition":"item_quantity","quantity":0}),
        json!({"condition":"item_quantity","name":"Rum","quantity":-1}),
        json!({"condition":"gold_changed","from":-1}),
        json!({"condition":"equipment_changed","slot":"head"}),
        json!({"condition":"in_game","timeout_ms":0}),
        json!({"condition":"in_game","timeout_ms":60001}),
        json!({"condition":"in_game","x":2}),
        json!({"condition":"made_up"}),
        json!({"condition":"dialog_changed"}),
        json!({"condition":"dialog_changed","revision":0}),
    ] {
        args["client"] = json!("42");
        let reply = rpc(
            &app,
            "tools/call",
            json!({"name":"wait_for","arguments":args}),
        )
        .await;
        assert!(
            reply["error"].is_object() || reply["result"]["isError"] == true,
            "{args}: {reply}"
        );
    }
}

#[tokio::test]
async fn disconnect_and_stale_data_interrupt_waits_and_reject_further_reads() {
    let identity = RegistryClientIdentity::from_hello(hello());
    for (change, code) in [
        (
            ConnectionEvent::SnapshotUnavailable {
                pid: 42,
                identity,
                reason: "gap".into(),
            },
            "observation_unavailable",
        ),
        (
            ConnectionEvent::Disconnected {
                pid: 42,
                identity: Some(identity),
                reason: "gone".into(),
            },
            "client_disconnected",
        ),
    ] {
        let data = wait_during(
            json!({"client":"42","condition":"map_changed"}),
            vec![change.clone()],
        )
        .await;
        assert_eq!(data["error"]["code"], code);
        let (state, mut registry) = state_and_registry();
        commit_change(&state, &mut registry, change);
        let app = enabled(state);
        for (tool, args) in [
            ("get_snapshot", json!({"client":"42"})),
            ("get_nearby_objects", json!({"client":"42"})),
            ("get_dialog", json!({"client":"42"})),
            ("get_inventory", json!({"client":"42"})),
            ("wait_for", json!({"client":"42","condition":"in_game"})),
        ] {
            let result = call(&app, tool, args).await;
            assert_eq!(result["structuredContent"]["error"]["code"], code);
        }
    }
}

#[tokio::test]
async fn in_game_can_wait_by_pid_before_the_first_snapshot() {
    let mut registry = Registry::new();
    registry.apply(&ConnectionEvent::Connected {
        pid: 42,
        hello: hello(),
        selected_version: SUPPORTED_VERSIONS.max,
    });
    let (events, _receiver) = mpsc::channel();
    let state = ApiState::new(registry.snapshot(), Arc::new(FakeLifecycle), events);
    let app = enabled(state.clone());
    let (reply, ()) = tokio::join!(
        call(
            &app,
            "wait_for",
            json!({"client":"42","condition":"in_game"})
        ),
        async {
            subscribed(&state, 1).await;
            let mut title = game_snapshot();
            title.lifecycle = ClientLifecycle::Title;
            commit_change(&state, &mut registry, replacement(title));
            commit_change(&state, &mut registry, replacement(game_snapshot()));
        }
    );
    assert_eq!(reply["structuredContent"]["condition"], "in_game");
}

#[tokio::test]
async fn name_selector_does_not_follow_a_replacement_instance() {
    let new = Hello {
        dll_instance_id: [0xcc; 16],
        ..hello()
    };
    let data = wait_during(
        json!({"client":"silo","condition":"map_changed"}),
        vec![
            ConnectionEvent::Connected {
                pid: 42,
                hello: new,
                selected_version: SUPPORTED_VERSIONS.max,
            },
            ConnectionEvent::Snapshot {
                pid: 42,
                identity: RegistryClientIdentity::from_hello(new),
                snapshot: Box::new(game_snapshot()),
            },
        ],
    )
    .await;
    assert_eq!(data["error"]["code"], "client_changed");
}

#[tokio::test]
async fn a_lagged_wait_reports_a_gap_instead_of_guessing() {
    let changes = (0..40)
        .map(|i| {
            let mut snapshot = game_snapshot();
            snapshot.revision += i + 1;
            replacement(snapshot)
        })
        .collect();
    let data = wait_during(
        json!({"client":"42","condition":"inventory_changed"}),
        changes,
    )
    .await;
    assert_eq!(data["error"]["code"], "wait_interrupted");
}

#[tokio::test]
async fn shutdown_interrupts_concurrent_waits_without_blocking_reads() {
    let state = state();
    let shutdown = Shutdown::new();
    let app = router_with_shutdown(state.clone(), shutdown.clone(), true);
    let mut waits = tokio::task::JoinSet::new();
    for i in 0..32 {
        let app = app.clone();
        let condition = if i == 0 {
            "spell_finished"
        } else {
            "inventory_changed"
        };
        waits.spawn(async move {
            call(
                &app,
                "wait_for",
                json!({"client":"42","condition":condition}),
            )
            .await
        });
    }
    subscribed(&state, 32).await;
    let excess = call(
        &app,
        "wait_for",
        json!({"client":"42","condition":"map_changed"}),
    )
    .await;
    assert_eq!(excess["structuredContent"]["error"]["code"], "wait_busy");
    let data = call(&app, "get_snapshot", json!({"client":"42"})).await;
    assert_eq!(data["structuredContent"]["observation"]["pid"], 42);
    shutdown.cancel();
    while let Some(result) = waits.join_next().await {
        assert_eq!(
            result.unwrap()["structuredContent"]["error"]["code"],
            "wait_interrupted"
        );
    }
    assert_eq!(state.observations.receiver_count(), 0);
    assert_eq!(state.published_events.receiver_count(), 0);
}

#[tokio::test]
async fn map_change_survives_a_transition_without_a_location() {
    let mut transition = game_snapshot();
    transition.lifecycle = ClientLifecycle::Transition;
    transition.character = None;
    let mut destination = game_snapshot();
    destination
        .character
        .as_mut()
        .unwrap()
        .location
        .as_mut()
        .unwrap()
        .id = 2;
    let data = wait_during(
        json!({"client":"42","condition":"map_changed"}),
        vec![replacement(transition), replacement(destination)],
    )
    .await;
    assert_eq!(data["previous_map_id"], 3001);
    assert_eq!(data["map_id"], 2);
}

#[tokio::test]
async fn spell_wait_ignores_already_committed_and_other_client_events_across_wraparound() {
    let mut initial = game_snapshot();
    initial.event_sequence = u32::MAX;
    let (state, mut registry) = state_and_registry_with_snapshot(initial);
    let app = enabled(state.clone());
    let (reply, ()) = tokio::join!(
        call(
            &app,
            "wait_for",
            json!({"client":"42","condition":"spell_finished","timeout_ms":1000})
        ),
        async {
            subscribed(&state, 1).await;
            let identity = RegistryClientIdentity::from_hello(hello());
            let cast = |sequence, slot| StateEvent {
                sequence,
                revision: 4,
                tick_ms: 600,
                update: StateUpdate::Ability(AbilityUpdate::SpellCast {
                    slot,
                    arguments: ModelSpellCastArguments::None,
                }),
            };
            for (source, sequence) in [
                (identity, u32::MAX),
                (
                    RegistryClientIdentity {
                        pid: 43,
                        ..identity
                    },
                    1,
                ),
            ] {
                state
                    .published_events
                    .send(PublishedEvent::State {
                        pid: source.pid,
                        identity: source,
                        event: Box::new(cast(sequence, 1)),
                        replaced_players: vec![],
                        ability_name: None,
                        target_name: None,
                        feedback: None,
                        pickup_feedback: None,
                        observed_at_utc: chrono::Utc::now(),
                    })
                    .unwrap();
            }
            commit_change(
                &state,
                &mut registry,
                ConnectionEvent::StateEvents {
                    pid: 42,
                    identity,
                    events: vec![cast(1, 7)],
                },
            );
        }
    );
    let data = &reply["structuredContent"];
    assert_eq!(data["slot"], 7, "{data}");
    assert_eq!(data["observation"]["event_sequence"], 1);
}
