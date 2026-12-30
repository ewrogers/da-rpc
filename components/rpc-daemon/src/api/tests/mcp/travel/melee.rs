use super::*;
use darpc_model::{EntityUpdate, ObjectUpdate};
use observations::{batch, replacement, wait_during};

fn setup(c: &mut Client, x: i32, dir: ModelDirection) {
    let mut s = c.snapshot();
    let objects = s.objects.as_mut().unwrap();
    let ModelWorldObject::Player {
        id,
        x: col,
        y,
        direction,
        ..
    } = &mut objects[0]
    else {
        unreachable!()
    };
    *id = 1234;
    *col = 11;
    *y = 22;
    *direction = dir;
    let ModelWorldObject::Creature { x: col, y, .. } = &mut objects[1] else {
        unreachable!()
    };
    *col = x;
    *y = 22;
    commit_change(&c.state, &mut c.registry, replacement(s));
}

#[tokio::test]
async fn checks_exact_facing_and_ambiguous_tiles() {
    let mut c = Client::new();
    setup(&mut c, 12, ModelDirection::East);
    let ahead = c.tool("get_facing_object", json!({})).await;
    assert_eq!(ahead["objects"][0]["id"], 2, "{ahead}");
    let q = json!({"object_id":2});
    let check = c.tool("check_attack_position", q.clone()).await;
    assert_eq!(check["attackable"], true, "{check}");
    for mut args in [
        json!({"condition":"facing_direction","direction":"east"}),
        json!({"condition":"facing_object","object_id":2}),
        json!({"condition":"target_adjacent","object_id":2}),
        json!({"condition":"target_attackable","object_id":2}),
    ] {
        args["timeout_ms"] = json!(100);
        let result = c.tool("wait_for", args.clone()).await;
        assert_eq!(result["condition"], args["condition"], "{result}");
    }
    let mut s = c.snapshot();
    let ModelWorldObject::Creature { y, .. } = &mut s.objects.as_mut().unwrap()[2] else {
        unreachable!()
    };
    *y = 22;
    commit_change(&c.state, &mut c.registry, replacement(s));
    let stacked = c.tool("check_attack_position", q.clone()).await;
    assert_eq!(stacked["stacked"], true);
    assert_eq!(stacked["attackable"], false);
    assert_eq!(
        c.tool("assail", q).await["error"]["code"],
        "unsafe_attack_position"
    );
    assert!(c.requests.try_recv().is_err());
}

#[tokio::test]
async fn guarded_assail_rechecks_target_and_reports_only_executed_submission() {
    let mut c = Client::new();
    setup(&mut c, 12, ModelDirection::East);
    let q = json!({"object_id":2});
    let (r, ()) = tokio::join!(c.tool("assail", q.clone()), async {
        let req = c.receive().await;
        let mut s = c.snapshot();
        let ModelWorldObject::Creature { x, .. } = &mut s.objects.as_mut().unwrap()[1] else {
            unreachable!()
        };
        *x = 13;
        req.reply.send(CommandReply::Snapshot(Box::new(s))).unwrap();
    });
    assert_eq!(r["error"]["code"], "unsafe_attack_position", "{r}");
    assert!(c.requests.try_recv().is_err());
    let (wait, (response, ())) = tokio::join!(
        c.tool(
            "wait_for",
            json!({"condition":"attack_submitted","timeout_ms":1500})
        ),
        async {
            observations::subscribed(&c.state, 1).await;
            tokio::join!(c.tool("assail", q), async {
                c.refresh().await;
                let attack = c.receive().await;
                assert!(matches!(
                    attack.operation,
                    ClientOperation::Command(CommandOperation::Submit {
                        kind: CommandKind::Assail,
                        ..
                    })
                ));
                attack.reply.send(accepted(CommandKind::Assail)).unwrap();
                let query = c.receive().await;
                assert!(matches!(
                    query.operation,
                    ClientOperation::Command(CommandOperation::Query { command_id: 13, .. })
                ));
                let CommandReply::Result(CommandResult::Status(mut status)) =
                    accepted(CommandKind::Assail)
                else {
                    unreachable!()
                };
                status.state = CommandState::Executed;
                query
                    .reply
                    .send(CommandReply::Result(CommandResult::Status(status)))
                    .unwrap();
            })
        }
    );
    assert_eq!(response["state"], "accepted", "{response}");
    assert_eq!(wait["command_id"], 13, "{wait}");
}

#[tokio::test]
async fn approach_verifies_one_step_turn_and_facing_without_attacking() {
    let fixture = terrain::Fixture::new();
    let mut c = fixture.client();
    setup(&mut c, 13, ModelDirection::North);
    let app = c.app.clone();
    let (result, ()) = tokio::join!(
        call(
            &app,
            "move_to_attack_position",
            json!({"client":"42","object_id":2})
        ),
        async {
            c.walk(step(3001)).await;
            let mut me = c.snapshot().objects.unwrap().remove(0);
            if let ModelWorldObject::Player { x, .. } = &mut me {
                *x = 12
            }
            c.commit(vec![
                started(),
                at_door(),
                StateUpdate::Object(ObjectUpdate::Moved(me.clone())),
                StateUpdate::Movement(MovementUpdate::Stopped {
                    source: OURS,
                    current: DOOR,
                    destination: Some(DOOR),
                    reached_destination: Some(true),
                    reason: MovementStopReason::Completed,
                }),
            ]);
            c.refresh().await;
            c.refresh().await;
            let turn = c.receive().await;
            assert!(matches!(
                turn.operation,
                ClientOperation::Command(CommandOperation::Submit {
                    kind: CommandKind::Turn(ModelDirection::East),
                    ..
                })
            ));
            turn.reply
                .send(accepted(CommandKind::Turn(ModelDirection::East)))
                .unwrap();
            if let ModelWorldObject::Player { direction, .. } = &mut me {
                *direction = ModelDirection::East
            }
            c.commit(vec![StateUpdate::Object(ObjectUpdate::DirectionChanged(
                me,
            ))]);
            c.refresh().await;
        }
    );
    assert_eq!(result["structuredContent"]["attackable"], true, "{result}");
    assert!(c.requests.try_recv().is_err());
}

#[tokio::test]
async fn health_changes_require_two_known_readings_and_preserve_batch_order() {
    let monster = game_snapshot().objects.unwrap().remove(1);
    let meter = |health_percent| {
        StateUpdate::Entity(EntityUpdate::Damaged {
            entity: monster.clone(),
            health_percent,
        })
    };
    for (condition, expected) in [
        ("target_health_decreased", 30),
        ("target_health_increased", 50),
    ] {
        let args = json!({"client":"42","object_id":2,"condition":condition,"timeout_ms":150});
        let hit = wait_during(
            args.clone(),
            vec![batch(vec![meter(60), meter(30), meter(50)])],
        )
        .await;
        assert_eq!(hit["health_percent"], expected, "{hit}");
        let miss = wait_during(
            args,
            vec![batch(vec![
                meter(60),
                StateUpdate::Object(ObjectUpdate::Disappeared(monster.clone())),
                StateUpdate::Object(ObjectUpdate::Appeared(monster.clone())),
                meter(expected),
            ])],
        )
        .await;
        assert_eq!(miss["error"]["code"], "wait_timeout", "{miss}");
    }
}

#[tokio::test]
async fn replacement_monster_on_same_tile_aborts_before_first_step() {
    let f = terrain::Fixture::new();
    let mut c = f.client();
    setup(&mut c, 13, ModelDirection::East);
    let (reply, ()) = tokio::join!(
        c.tool("move_to_attack_position", json!({"object_id":2})),
        async {
            let request = c.receive().await;
            let mut fresh = c.snapshot();
            let ModelWorldObject::Creature { sprite, .. } = &mut fresh.objects.as_mut().unwrap()[1]
            else {
                unreachable!()
            };
            *sprite = Some(888);
            request
                .reply
                .send(CommandReply::Snapshot(Box::new(fresh)))
                .unwrap();
        }
    );
    assert_eq!(reply["error"]["code"], "target_moved", "{reply}");
    assert!(c.requests.try_recv().is_err());
}

#[tokio::test]
async fn missing_local_player_and_wrong_command_do_not_confirm_an_attack() {
    let c = Client::new();
    let r = c.tool("get_facing_object", json!({})).await;
    assert_eq!(r["error"]["code"], "facing_unavailable");
    let (r, ()) = tokio::join!(
        c.tool(
            "wait_for",
            json!({"condition":"attack_submitted","command_id":13,"timeout_ms":800})
        ),
        async {
            let request = c.receive().await;
            assert!(matches!(
                request.operation,
                ClientOperation::Command(CommandOperation::Query { command_id: 13, .. })
            ));
            request
                .reply
                .send(accepted(CommandKind::Turn(ModelDirection::North)))
                .unwrap();
        }
    );
    assert_eq!(r["error"]["code"], "attack_not_submitted", "{r}");
}
