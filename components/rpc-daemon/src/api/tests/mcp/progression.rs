use super::{
    observations::{batch, replacement, wait_during},
    *,
};
use darpc_model::{ProgressionStatus, StatusUpdate};

async fn tool(app: &Router, name: &str, mut args: Value) -> Value {
    args["client"] = json!("42");
    call(app, name, args).await["structuredContent"].clone()
}

fn counters(xp: u32, ap: u32, gold: u32) -> StateUpdate {
    StateUpdate::Status(StatusUpdate {
        gold: Some(gold),
        progression: Some(ProgressionStatus {
            experience: xp,
            ability_points: ap,
            experience_to_next_level: 10,
            ability_to_next_level: 20,
        }),
        ..Default::default()
    })
}

fn changes() -> ConnectionEvent {
    batch(vec![
        counters(1010, 13, 109),
        counters(990, 9, 90),
        counters(995, 10, 90),
    ])
}

#[tokio::test]
async fn current_levels_filters_and_inclusive_thresholds() {
    let app = enabled(state());
    let p = tool(&app, "get_progression", json!({})).await;
    assert_eq!(p["experience"], 1000);
    assert_eq!(p["ability_to_next_level"], 30);
    let book = tool(
        &app,
        "get_ability_progress",
        json!({"kind":"spell","name":"miST"}),
    )
    .await;
    assert_eq!(
        book["spells"],
        json!([{"slot":1,"name":"Mist","level":1,"max_level":100}])
    );
    assert!(book["skills"].is_null());
    for (condition, threshold) in [
        ("experience_at_least", 1000),
        ("ability_points_at_least", 10),
    ] {
        let data = tool(
            &app,
            "wait_for",
            json!({"condition":condition,"threshold":threshold,"timeout_ms":100}),
        )
        .await;
        assert_eq!(data["condition"], condition, "{data}");
    }
}

#[tokio::test]
async fn gains_count_positive_steps_even_when_totals_fall() {
    for (condition, amount) in [("experience_gained", 15), ("ability_points_gained", 4)] {
        let result = wait_during(
            json!({"client":"42","condition":condition,"amount":amount,"timeout_ms":500}),
            vec![changes()],
        )
        .await;
        assert_eq!(result["gained"], amount, "{result}");
    }
    let (state, mut registry) = state_and_registry();
    let app = enabled(state.clone());
    let started = tool(&app, "start_session", json!({})).await;
    assert_eq!(started["experience"]["gained"], 0, "{started}");
    assert!(started["experience"]["gained_per_hour"].is_null());
    commit_change(&state, &mut registry, changes());
    let stats = tool(&app, "get_session_stats", json!({})).await;
    for (key, gained, net) in [
        ("experience", 15, -5),
        ("ability_points", 4, 0),
        ("gold", 10, -9),
    ] {
        assert_eq!(stats[key]["gained"], gained, "{stats}");
        assert_eq!(stats[key]["net"], net);
    }
    let same = tool(&app, "start_session", json!({})).await;
    assert_eq!(same["experience"]["start"], 1000);
    let reset = tool(&app, "start_session", json!({"reset":true})).await;
    assert_eq!(reset["experience"]["start"], 995);
    assert_eq!(reset["experience"]["gained"], 0);
}

#[tokio::test]
async fn level_waits_track_named_abilities_across_slot_moves() {
    let mut game = game_snapshot();
    let c = game.character.as_mut().unwrap();
    c.progression.level += 1;
    c.progression.ability_level += 1;
    c.skillbook.as_mut().unwrap()[0].level += 1;
    let spells = c.spellbook.as_mut().unwrap();
    spells[0].slot = 1;
    spells[1].slot = 7;
    spells[1].level += 1;
    for (mut q, level) in [
        (json!({"condition":"level_up"}), 51),
        (json!({"condition":"ability_level_up"}), 3),
        (json!({"condition":"skill_level_up"}), 11),
        (json!({"condition":"spell_level_up","name":"mist"}), 2),
    ] {
        q["client"] = json!("42");
        q["timeout_ms"] = json!(500);
        let result = wait_during(q, vec![replacement(game.clone())]).await;
        assert_eq!(result["level"], level, "{result}");
    }
    let (state, mut registry) = state_and_registry();
    let app = enabled(state.clone());
    tool(&app, "start_session", json!({})).await;
    commit_change(&state, &mut registry, replacement(game));
    let stats = tool(&app, "get_session_stats", json!({})).await;
    assert_eq!(stats["improvements"].as_array().unwrap().len(), 2);
    assert_eq!(stats["improvements"][1]["slot"], 7);
    assert_eq!(stats["improvements"][1]["previous_level"], 1);
}

#[tokio::test]
async fn missing_ap_and_snapshot_gaps_do_not_invent_gains() {
    let mut game = game_snapshot();
    game.character.as_mut().unwrap().progression.ability_points = None;
    let (state, mut registry) = state_and_registry_with_snapshot(game.clone());
    let app = enabled(state.clone());
    let first = tool(&app, "start_session", json!({})).await;
    assert_eq!(first.get("ability_points"), Some(&Value::Null));
    game.event_sequence += 5;
    game.character.as_mut().unwrap().progression.experience = 2000;
    commit_change(&state, &mut registry, replacement(game.clone()));
    let stats = tool(&app, "get_session_stats", json!({})).await;
    assert_eq!(stats["observation_gaps"], 1);
    assert_eq!(stats["experience"]["net"], 1000);
    assert_eq!(stats["experience"]["gained"], 0);
    game.world_generation += 1;
    commit_change(&state, &mut registry, replacement(game));
    let result = tool(&app, "get_session_stats", json!({})).await;
    assert_eq!(result["error"]["code"], "session_not_started", "{result}");
}

#[tokio::test]
async fn gain_wait_starts_at_subscription_and_rejects_character_changes() {
    let (state, mut registry) = state_and_registry();
    let app = enabled(state.clone());
    commit_change(&state, &mut registry, changes());
    let result = tool(
        &app,
        "wait_for",
        json!({"condition":"experience_gained","timeout_ms":100}),
    )
    .await;
    assert_eq!(result["error"]["code"], "wait_timeout", "{result}");
    let mut other = game_snapshot();
    let c = other.character.as_mut().unwrap();
    c.id = Some(8888);
    c.progression.experience = 9000;
    let result = wait_during(
        json!({"client":"42","condition":"experience_gained","timeout_ms":500}),
        vec![replacement(other)],
    )
    .await;
    assert_eq!(result["error"]["code"], "character_changed", "{result}");
}

#[tokio::test]
async fn ambiguous_names_and_unrelated_training_do_not_match() {
    let mut game = game_snapshot();
    let spells = game.character.as_mut().unwrap().spellbook.as_mut().unwrap();
    spells[1].level += 1;
    spells[2].name = Some("MIST".into());
    for name in ["Mist", "Fas Spiorad"] {
        let result = wait_during(
            json!({"client":"42","condition":"spell_level_up","name":name,"timeout_ms":100}),
            vec![replacement(game.clone())],
        )
        .await;
        assert_eq!(result["error"]["code"], "wait_timeout", "{result}");
    }
}
