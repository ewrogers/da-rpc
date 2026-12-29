use super::{
    observations::{replacement, wait_during},
    *,
};

#[tokio::test]
async fn learned_skills_and_spells_route_exactly_once_with_their_arguments() {
    for selector in [
        json!({"client":"silo","name":"aSSail"}),
        json!({"client":"42","slot":4}),
    ] {
        routed(
            game_snapshot(),
            "use_skill",
            selector,
            None,
            Some(CommandKind::UseSkill(SkillSlot::new(4).unwrap())),
        )
        .await;
    }
    let object = SpellArguments::Target(SpellTarget::Object(1.try_into().unwrap()));
    for (mut args, slot, arguments) in [
        (json!({"name":"mIsT"}), 1, SpellArguments::None),
        (json!({"slot":2}), 2, SpellArguments::None),
        (json!({"slot":2,"target":"eIDolon"}), 2, object),
        (json!({"name":"Ao Puinsein","target":1}), 2, object),
        (
            json!({"slot":2,"target":{"x":0,"y":79}}),
            2,
            SpellArguments::Target(SpellTarget::Tile { x: 0, y: 79 }),
        ),
        (
            json!({"slot":7,"input":"example"}),
            7,
            SpellArguments::Input(SpellInput::new("example").unwrap()),
        ),
    ] {
        args["client"] = json!("42");
        routed(
            game_snapshot(),
            "cast_spell",
            args,
            None,
            Some(CommandKind::CastSpell(SpellCast {
                slot: SpellSlot::new(slot).unwrap(),
                arguments,
            })),
        )
        .await;
    }
}

#[tokio::test]
async fn unknown_or_malformed_abilities_never_dispatch() {
    let (sender, receiver) = mpsc::sync_channel(1);
    let app = enabled(state().with_command_sender(sender));
    for (name, mut args) in [
        ("use_skill", json!({})),
        ("use_skill", json!({"slot":4,"name":"Assail"})),
        ("use_skill", json!({"name":"Assail","target":1})),
        ("use_skill", json!({"slot":91})),
        ("use_skill", json!({"slot":5})),
        ("use_skill", json!({"name":" "})),
        ("cast_spell", json!({"name":"Mist","slot":1})),
        ("cast_spell", json!({"name":"missing"})),
        ("cast_spell", json!({"slot":0})),
        ("cast_spell", json!({"slot":1,"target":1})),
        ("cast_spell", json!({"slot":2,"target":0})),
        ("cast_spell", json!({"slot":2,"target":99999})),
        ("cast_spell", json!({"slot":2,"target":"unknown"})),
        ("cast_spell", json!({"slot":2,"target":{"x":100,"y":0}})),
        ("cast_spell", json!({"slot":2,"target":1,"input":"x"})),
        ("cast_spell", json!({"slot":7})),
        ("cast_spell", json!({"slot":7,"input":"x".repeat(101)})),
        ("cast_spell", json!({"slot":7,"input":"é"})),
        ("wait_for", json!({"condition":"skill_ready","slot":0})),
        (
            "wait_for",
            json!({"condition":"spell_ready","name":"Mist","slot":1}),
        ),
        (
            "wait_for",
            json!({"condition":"skill_ready","name":"missing"}),
        ),
    ] {
        args["client"] = json!("42");
        let reply = rpc(&app, "tools/call", json!({"name":name,"arguments":args})).await;
        assert!(
            reply["error"].is_object() || reply["result"]["isError"] == true,
            "{args}: {reply}"
        );
        assert!(receiver.try_recv().is_err(), "{args}");
    }
}

#[tokio::test]
async fn duplicate_names_fail_for_waits_and_actions() {
    let mut snapshot = game_snapshot();
    let character = snapshot.character.as_mut().unwrap();
    let skills = character.skillbook.as_mut().unwrap();
    let mut skill = skills[0].clone();
    skill.slot = 5;
    skills.push(skill);
    let spells = character.spellbook.as_mut().unwrap();
    let mut spell = spells[1].clone();
    spell.slot = 6;
    spells.push(spell);
    let app = enabled(state_with_snapshot(snapshot));
    for (tool, mut args, code) in [
        (
            "use_skill",
            json!({"name":"assail"}),
            "ambiguous_skill_name",
        ),
        ("cast_spell", json!({"name":"Mist"}), "ambiguous_spell_name"),
        (
            "wait_for",
            json!({"condition":"skill_ready","name":"Assail"}),
            "ambiguous_skill_name",
        ),
        (
            "wait_for",
            json!({"condition":"spell_ready","name":"mist"}),
            "ambiguous_spell_name",
        ),
    ] {
        args["client"] = json!("42");
        let result = call(&app, tool, args).await;
        assert_eq!(
            result["structuredContent"]["error"]["code"], code,
            "{result}"
        );
    }
}

#[tokio::test]
async fn readiness_uses_observed_cooldowns_even_when_remaining_time_is_unknown() {
    let app = enabled(state());
    let ready = call(
        &app,
        "wait_for",
        json!({"client":"silo","condition":"spell_ready","name":"MIST","timeout_ms":100}),
    )
    .await;
    assert_eq!(ready["structuredContent"]["slot"], 1, "{ready}");
    for (condition, selector, slot) in [
        ("skill_ready", json!({"name":"assail"}), 4),
        ("spell_ready", json!({"slot":7}), 7),
    ] {
        let mut snapshot = game_snapshot();
        let character = snapshot.character.as_mut().unwrap();
        let cooldown = if condition == "skill_ready" {
            &mut character.skillbook.as_mut().unwrap()[0].cooldown
        } else {
            &mut character.spellbook.as_mut().unwrap()[0].cooldown
        };
        cooldown.active = false;
        cooldown.remaining_ms = None;
        snapshot.revision += 1;
        let mut args = selector;
        args["client"] = json!("42");
        args["condition"] = json!(condition);
        args["timeout_ms"] = json!(500);
        let result = wait_during(args, vec![replacement(snapshot)]).await;
        assert_eq!(result["slot"], slot, "{result}");
        assert_eq!(result["observation"]["revision"], 4);
    }
}

#[tokio::test]
async fn effect_removal_distinguishes_missing_observation_from_absence() {
    let mut unknown = game_snapshot();
    unknown.character.as_mut().unwrap().effects = None;
    let mut removed = game_snapshot();
    removed.character.as_mut().unwrap().effects = Some(vec![]);
    removed.revision += 1;
    let args = json!({"client":"42","condition":"effect_removed","icon":300,"timeout_ms":500});
    let result = wait_during(
        args,
        vec![replacement(unknown), replacement(removed.clone())],
    )
    .await;
    assert_eq!(result["icon"], 300, "{result}");
    assert_eq!(result["observation"]["revision"], 4);
    let result = wait_during(
        json!({"client":"42","condition":"effect_removed","timeout_ms":500}),
        vec![replacement(removed)],
    )
    .await;
    assert_eq!(result["icon"], 300);
    let immediate = call(
        &enabled(state()),
        "wait_for",
        json!({"client":"42","condition":"effect_removed","icon":301,"timeout_ms":100}),
    )
    .await;
    assert_eq!(immediate["structuredContent"]["icon"], 301);
}
