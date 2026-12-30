use super::{
    observations::{batch, replacement, wait_during},
    *,
};
use darpc_model::{EntityUpdate, GroupMember, GroupState, ObjectUpdate};

fn actor(index: usize) -> ModelWorldObject {
    game_snapshot().objects.unwrap().remove(index)
}

fn damage(index: usize, health_percent: u8) -> StateUpdate {
    StateUpdate::Entity(EntityUpdate::Damaged {
        entity: actor(index),
        health_percent,
    })
}

async fn read(app: &Router, name: &str, mut args: Value) -> Value {
    args["client"] = json!("42");
    call(app, name, args).await["structuredContent"].clone()
}

#[tokio::test]
async fn unknown_is_not_zero_and_lowest_uses_distance_type_and_id() {
    let (state, mut registry) = state_and_registry();
    let app = enabled(state.clone());
    let target = json!({"object_id":1});
    let unknown = read(&app, "get_object", target.clone()).await;
    assert_eq!(unknown.get("health"), Some(&Value::Null));
    assert_eq!(unknown["object"]["name"], "Eidolon");
    assert!(read(&app, "find_lowest_health_object", json!({})).await["object"].is_null());
    commit_change(
        &state,
        &mut registry,
        batch(vec![damage(0, 0), damage(1, 20), damage(2, 1)]),
    );
    let result = read(&app, "get_object", target).await;
    assert_eq!(result["health"]["health_percent"], 0);
    assert!(result["health"]["observed_at_unix_ms"].is_number());
    for (args, id) in [
        (json!({}), 1),
        (json!({"types":["monster"]}), 2),
        (json!({"max_distance":2}), 2),
    ] {
        let found = read(&app, "find_lowest_health_object", args).await;
        assert_eq!(found["object"]["id"], id, "{found}");
    }
    assert!(
        read(&app, "find_lowest_health_object", json!({"max_distance":1})).await["object"]
            .is_null()
    );
}

fn events() -> Vec<StateUpdate> {
    vec![
        damage(0, 30),
        StateUpdate::Entity(EntityUpdate::Animated {
            entity: actor(1),
            animation: 7,
            duration_10ms: 8,
        }),
        StateUpdate::Entity(EntityUpdate::Effect {
            entity: actor(0),
            source: Some(actor(1)),
            effect: 22,
            frame_interval_ms: Some(50),
        }),
        damage(1, 60),
    ]
}

#[tokio::test]
async fn history_filters_before_limiting_and_live_waits_select_individual_events() {
    let (state, mut registry) = state_and_registry();
    let app = enabled(state.clone());
    commit_change(&state, &mut registry, batch(events()));
    let history = read(&app, "get_combat_events", json!({})).await;
    assert_eq!(history["events"][0]["health_percent"], 60, "{history}");
    assert_eq!(history["events"][1]["source_id"], 2);
    assert_eq!(history["events"][2]["initial_duration_ms"], 80);
    let filtered = read(
        &app,
        "get_combat_events",
        json!({"object_id":1,"kind":"damage","limit":1}),
    )
    .await;
    assert_eq!(filtered["events"][0]["event_sequence"], 3);
    assert_eq!(filtered["events"].as_array().unwrap().len(), 1);
    for (mut q, seq) in [
        (json!({"condition":"object_damaged","object_id":2}), 6),
        (json!({"condition":"object_animation","animation":7}), 4),
        (
            json!({"condition":"object_effect","effect":22,"object_id":1,"source_id":2}),
            5,
        ),
    ] {
        q["client"] = json!("42");
        q["timeout_ms"] = json!(500);
        let result = wait_during(q, vec![batch(events())]).await;
        assert_eq!(result["observation"]["event_sequence"], seq, "{result}");
    }
    let past = read(
        &app,
        "wait_for",
        json!({"condition":"object_damaged","timeout_ms":15}),
    )
    .await;
    assert_eq!(past["error"]["code"], "wait_timeout");
}

#[tokio::test]
async fn health_waits_are_strict_and_full_requires_a_known_meter() {
    for (mut q, percent, matched) in [
        (
            json!({"condition":"object_health_above","threshold":50}),
            51,
            true,
        ),
        (
            json!({"condition":"object_health_below","threshold":50}),
            49,
            true,
        ),
        (
            json!({"condition":"object_health_below","threshold":50}),
            50,
            false,
        ),
        (json!({"condition":"object_health_full"}), 99, false),
        (json!({"condition":"object_health_full"}), 100, true),
    ] {
        q["client"] = json!("42");
        q["object_id"] = json!(2);
        q["timeout_ms"] = json!(100);
        let result = wait_during(q.clone(), vec![batch(vec![damage(1, percent)])]).await;
        if matched {
            assert_eq!(result["health"]["health_percent"], percent, "{result}");
        } else {
            assert_eq!(result["error"]["code"], "wait_timeout", "{result}");
        }
    }
}

#[tokio::test]
async fn group_roster_keeps_unknown_peers_and_matches_observed_names() {
    let mut s = game_snapshot();
    s.group = Some(GroupState {
        members: ["Silo", "Eidolon", "Other"]
            .into_iter()
            .map(|name| GroupMember {
                name: name.into(),
                is_leader: false,
            })
            .collect(),
        ..Default::default()
    });
    let (state, mut registry) = state_and_registry_with_snapshot(s);
    let app = enabled(state.clone());
    commit_change(&state, &mut registry, batch(vec![damage(0, 39)]));
    let group = read(&app, "get_group_health", json!({})).await;
    let members = group["members"].as_array().unwrap();
    assert_eq!(members.len(), 2);
    assert_eq!(members[0]["health"]["health_percent"], 39);
    assert_eq!(members[1].get("health"), Some(&Value::Null));
    let result=read(&app,"wait_for",json!({"condition":"group_member_health_below","name":"EIDOLON","threshold":40,"timeout_ms":100})).await;
    assert_eq!(result["object_id"], 1, "{result}");
}

#[tokio::test]
async fn replacements_and_snapshot_gaps_invalidate_health() {
    for reuse in [true, false] {
        let (state, mut registry) = state_and_registry();
        let app = enabled(state.clone());
        let mut updates = vec![damage(0, 5)];
        if reuse {
            updates.push(StateUpdate::Object(ObjectUpdate::Disappeared(actor(0))));
            updates.push(StateUpdate::Object(ObjectUpdate::Appeared(actor(0))));
        }
        commit_change(&state, &mut registry, batch(updates));
        if !reuse {
            let mut fresh = game_snapshot();
            fresh.revision += 3;
            fresh.event_sequence += 3;
            commit_change(&state, &mut registry, replacement(fresh));
        }
        let r = read(&app, "get_object", json!({"object_id":1})).await;
        assert_eq!(r.get("health"), Some(&Value::Null), "{r}");
    }
}

#[tokio::test]
async fn map_changes_clear_history_and_health_and_invalid_filters_fail_fast() {
    let (state, mut registry) = state_and_registry();
    let app = enabled(state.clone());
    commit_change(&state, &mut registry, batch(events()));
    let mut fresh = game_snapshot();
    fresh.revision += 6;
    fresh.event_sequence += 6;
    fresh
        .character
        .as_mut()
        .unwrap()
        .location
        .as_mut()
        .unwrap()
        .id = 3002;
    commit_change(&state, &mut registry, replacement(fresh));
    assert_eq!(
        read(&app, "get_combat_events", json!({})).await["events"],
        json!([])
    );
    assert!(read(&app, "get_object", json!({"object_id":1})).await["health"].is_null());
    for args in [
        json!({"condition":"object_health_above","threshold":101,"object_id":1}),
        json!({"condition":"group_member_health_below","threshold":70,"name":" "}),
    ] {
        let result = read(&app, "wait_for", args).await;
        assert_eq!(result["error"]["code"], "invalid_wait", "{result}");
    }
    for limit in [0, 101] {
        assert!(read(&app, "get_combat_events", json!({"limit":limit})).await["error"].is_object());
    }
}

#[tokio::test]
async fn identical_health_prefers_the_nearer_actor_and_filters_do_not_match_other_sources() {
    let (state, mut registry) = state_and_registry();
    let app = enabled(state.clone());
    commit_change(
        &state,
        &mut registry,
        batch(vec![damage(0, 60), damage(1, 60)]),
    );
    let nearest = read(&app, "find_lowest_health_object", json!({})).await;
    assert_eq!(nearest["object"]["id"], 2);
    let result = wait_during(
        json!({"client":"42","condition":"object_effect","source_id":3,"timeout_ms":80}),
        vec![batch(events())],
    )
    .await;
    assert_eq!(result["error"]["code"], "wait_timeout");
}

#[tokio::test]
async fn readiness_and_target_checks_use_learned_slots_without_acting() {
    let app = enabled(state());
    let ready = read(&app, "get_ready_abilities", json!({})).await;
    assert_eq!(ready["skills"], json!([]));
    assert_eq!(
        ready["spells"],
        json!([{"slot":1,"name":"Mist"},{"slot":2,"name":"Ao Puinsein"}])
    );
    let wait = read(
        &app,
        "wait_for",
        json!({"condition":"ability_ready","kind":"spell","name":"mist","timeout_ms":100}),
    )
    .await;
    assert_eq!(wait["slot"], 1, "{wait}");
    for (target, limit, expected) in [
        (json!(2), 1, false),
        (json!("Eidolon"), 3, true),
        (json!({"x":11,"y":20}), 2, true),
    ] {
        let checked = read(
            &app,
            "check_spell_target",
            json!({"slot":2,"target":target,"max_distance":limit}),
        )
        .await;
        assert_eq!(checked["in_range"], expected, "{checked}");
        assert_eq!(checked["off_cooldown"], true);
    }
    let own = read(
        &app,
        "check_spell_target",
        json!({"slot":2,"max_distance":0}),
    )
    .await;
    assert_eq!(own["distance"], 0);
    for args in [
        json!({"slot":2,"target":999}),
        json!({"slot":7}),
        json!({"slot":1,"target":2}),
    ] {
        let result = read(&app, "check_spell_target", args).await;
        assert!(result["error"]["code"].is_string(), "{result}");
    }
}

#[tokio::test]
async fn target_waits_and_search_share_visibility_health_and_bearing() {
    let app = enabled(state());
    let found = read(&app, "find_targets", json!({"direction":"north","limit":1})).await;
    assert_eq!(found["targets"][0]["object"]["id"], 2, "{found}");
    assert!(found["targets"][0]["health"].is_null());
    assert_eq!(
        read(&app, "find_targets", json!({"health_below":100})).await["targets"],
        json!([])
    );
    let target=wait_during(json!({"client":"42","condition":"target_available","types":["monster"],"max_distance":2,"direction":"north","health_below":40,"timeout_ms":500}),vec![batch(vec![damage(1,39)])]).await;
    assert_eq!(target["object"]["id"], 2, "{target}");
    for (condition, distance, id, positive) in [
        ("target_in_range", 2, 2, true),
        ("target_out_of_range", 1, 2, true),
        ("target_out_of_range", 2, 2, false),
        ("target_out_of_range", 1, 999, false),
    ] {
        let wait = read(
            &app,
            "wait_for",
            json!({"condition":condition,"object_id":id,"distance":distance,"timeout_ms":100}),
        )
        .await;
        if positive {
            assert_eq!(wait["distance"], 2, "{wait}");
        } else {
            assert_eq!(wait["error"]["code"], "wait_timeout", "{wait}");
        }
    }
}

#[tokio::test]
async fn cast_progress_is_separate_from_previous_target_and_cancellation_is_explicit() {
    use darpc_model::{AbilityUpdate::*, SpellCancellationSource, SpellCastArguments};
    let updates = vec![
        StateUpdate::Ability(SpellCast {
            slot: 2,
            arguments: SpellCastArguments::Target {
                id: Some(2),
                x: 11,
                y: 20,
            },
        }),
        StateUpdate::Ability(SpellBegin {
            slot: 7,
            total_lines: 4,
        }),
        StateUpdate::Ability(SpellChant {
            slot: 7,
            line: 1,
            total_lines: 4,
        }),
    ];
    let (state, mut registry) = state_and_registry();
    let app = enabled(state.clone());
    commit_change(&state, &mut registry, batch(updates.clone()));
    let status = read(&app, "get_cast_status", json!({})).await;
    assert_eq!(status["active"]["line"], 1, "{status}");
    assert_eq!(status["active"]["name"], "Fas Spiorad");
    assert!(status["active"].get("target").is_none());
    assert_eq!(status["last"]["target"]["object_id"], 2);
    let mut all = updates;
    all.push(StateUpdate::Ability(SpellCancelled {
        slot: 7,
        source: SpellCancellationSource::Replaced,
    }));
    for (condition, key, expected) in [
        ("cast_started", "total_lines", json!(4)),
        ("cast_interrupted", "source", json!("replaced")),
    ] {
        let result = wait_during(
            json!({"client":"42","condition":condition,"slot":7,"timeout_ms":500}),
            vec![batch(all.clone())],
        )
        .await;
        assert_eq!(result[key], expected, "{result}");
    }
    let idle = read(
        &enabled(super::state()),
        "wait_for",
        json!({"condition":"cast_idle","timeout_ms":100}),
    )
    .await;
    assert_eq!(idle["condition"], "cast_idle", "{idle}");
}
