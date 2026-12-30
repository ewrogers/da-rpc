use super::{
    observations::{batch, wait_during},
    *,
};
use darpc_model::{
    GroupInvitation, GroupInvitationCloseReason, GroupMember, GroupState, GroupUpdate,
};
use darpc_protocol::GroupInvitationAction;

mod open;

fn member(name: &str, is_leader: bool) -> GroupMember {
    GroupMember {
        name: name.into(),
        is_leader,
    }
}

fn invitation(id: u32, inviter: &str) -> GroupInvitation {
    GroupInvitation {
        id,
        inviter: inviter.into(),
        received_tick_ms: None,
    }
}

fn roster() -> GroupState {
    GroupState {
        members: vec![member("Silo", false), member("Eidolon", true)],
        is_group_open: Some(true),
        ..Default::default()
    }
}

fn with_group(group: GroupState) -> ModelClientSnapshot {
    ModelClientSnapshot {
        group: Some(group),
        ..game_snapshot()
    }
}

#[tokio::test]
async fn get_group_preserves_missing_solo_and_grouped_state() {
    let absent = routed(
        game_snapshot(),
        "get_group",
        json!({"client":"42"}),
        None,
        None,
    )
    .await;
    assert_eq!(absent.get("group"), Some(&Value::Null));
    let solo = routed(
        with_group(GroupState::default()),
        "get_group",
        json!({"client":"silo"}),
        None,
        None,
    )
    .await;
    assert_eq!(solo["group"]["members"], json!([]));
    assert_eq!(solo["group"].get("is_group_open"), Some(&Value::Null));
    assert!(solo["group"].get("auto_accept").is_none());
    let mut group = roster();
    group.invitations.push(invitation(7, "Aster"));
    group.auto_accept = Some(false);
    let reply = routed(
        with_group(group),
        "get_group",
        json!({"client":"silo"}),
        None,
        None,
    )
    .await;
    assert_eq!(reply["observation"]["pid"], 42);
    assert_eq!(
        reply["group"],
        json!({
            "members":[{"name":"Silo","is_leader":false},{"name":"Eidolon","is_leader":true}],
            "invitations":[{"id":7,"inviter":"Aster"}],
            "auto_accept":false,"is_group_open":true
        })
    );
}

#[tokio::test]
async fn invitations_resolve_player_ids_and_allow_names_outside_the_visible_set() {
    for (target, expected) in [(json!(1), "Eidolon"), (json!("Aster"), "Aster")] {
        routed(
            game_snapshot(),
            "invite_to_group",
            json!({"client":"42","target":target}),
            None,
            Some(CommandKind::Group(GroupCommand::Invite(
                GroupText::new(expected).unwrap(),
            ))),
        )
        .await;
    }
    let mut snapshot = game_snapshot();
    snapshot.character.as_mut().unwrap().id = Some(1);
    let reply = routed(
        snapshot,
        "invite_to_group",
        json!({"client":"42","target":1}),
        None,
        None,
    )
    .await;
    assert_eq!(reply["error"]["code"], "invalid_group_request");
    let mut partial = game_snapshot();
    let me = partial.character.as_mut().unwrap();
    me.id = None;
    me.name = Some("eIDolon".into());
    let reply = routed(
        partial,
        "invite_to_group",
        json!({"client":"42","target":1}),
        None,
        None,
    )
    .await;
    assert_eq!(reply["error"]["code"], "invalid_group_request");

    let mut anonymous = game_snapshot();
    let ModelWorldObject::Player { name, .. } = &mut anonymous.objects.as_mut().unwrap()[0] else {
        unreachable!()
    };
    *name = None;
    let reply = routed(
        anonymous,
        "invite_to_group",
        json!({"client":"42","target":1}),
        None,
        None,
    )
    .await;
    assert_eq!(reply["error"]["code"], "player_name_unavailable");
}

#[tokio::test]
async fn answers_only_the_requested_pending_invitation_once() {
    let group = GroupState {
        invitations: vec![invitation(6, "Aster"), invitation(7, "Eidolon")],
        ..Default::default()
    };
    for (action, expected) in [
        ("accept", GroupInvitationAction::Accept),
        ("decline", GroupInvitationAction::Decline),
    ] {
        let args = json!({"client":"42","invitation_id":7,"action":action});
        routed(
            with_group(group.clone()),
            "respond_to_group_invite",
            args.clone(),
            None,
            Some(CommandKind::Group(GroupCommand::Respond {
                invitation_id: 7,
                action: expected,
            })),
        )
        .await;
        let reply = routed(
            with_group(GroupState::default()),
            "respond_to_group_invite",
            args,
            None,
            None,
        )
        .await;
        assert_eq!(reply["error"]["code"], "group_invitation_not_found");
    }
}

#[tokio::test]
async fn leave_rechecks_membership_and_submits_one_toggle() {
    let mut led = roster();
    led.members[0].is_leader = true;
    led.members[1].is_leader = false;
    let mut unmarked = roster();
    unmarked.members[1].is_leader = false;
    for group in [led, unmarked] {
        let error = routed(
            with_group(group.clone()),
            "leave_group",
            json!({"client":"silo"}),
            None,
            None,
        )
        .await;
        assert_eq!(error["error"]["code"], "disband_confirmation_required");
        routed(
            with_group(group),
            "leave_group",
            json!({"client":"42","confirm_disband":true}),
            Some(SnapshotFreshness::Fresh),
            Some(CommandKind::Group(GroupCommand::Toggle)),
        )
        .await;
    }
    routed(
        with_group(roster()),
        "leave_group",
        json!({"client":"42"}),
        Some(SnapshotFreshness::Fresh),
        Some(CommandKind::Group(GroupCommand::Toggle)),
    )
    .await;
}

#[tokio::test]
async fn leave_never_toggles_invitations_for_a_solo_or_unknown_character() {
    let mut missing = roster();
    missing.members.remove(0);
    for (snapshot, code) in [
        (game_snapshot(), "group_unavailable"),
        (with_group(GroupState::default()), "not_grouped"),
        (with_group(missing), "group_member_unknown"),
    ] {
        let reply = routed(
            snapshot,
            "leave_group",
            json!({"client":"42","confirm_disband":true}),
            None,
            None,
        )
        .await;
        assert_eq!(reply["error"]["code"], code);
    }
}

#[tokio::test]
async fn a_new_leader_or_character_during_the_leave_check_prevents_dispatch() {
    let mut promoted = roster();
    promoted.members[0].is_leader = true;
    promoted.members[1].is_leader = false;
    let mut changed = with_group(roster());
    changed.character.as_mut().unwrap().id = Some(999);
    for snapshot in [
        with_group(promoted),
        changed,
        with_group(GroupState::default()),
    ] {
        let (sender, receiver) = mpsc::sync_channel(1);
        let (events, _events) = mpsc::channel();
        let (_, registry) = state_and_registry_with_snapshot(with_group(roster()));
        let state = ApiState::new(registry.snapshot(), Arc::new(FakeLifecycle), events);
        let app = enabled(state.with_command_sender(sender));
        let worker = std::thread::spawn(move || {
            let call = receiver.recv_timeout(Duration::from_secs(3)).unwrap();
            assert_eq!(
                call.operation,
                ClientOperation::Snapshot(SnapshotFreshness::Fresh)
            );
            call.reply
                .send(CommandReply::Snapshot(Box::new(snapshot)))
                .unwrap();
            receiver
        });
        let reply = call(&app, "leave_group", json!({"client":"42"})).await;
        assert!(worker.join().unwrap().try_recv().is_err());
        assert_eq!(reply["structuredContent"]["error"]["code"], "group_changed");
    }
}

#[tokio::test]
async fn malformed_group_requests_and_self_invites_never_dispatch() {
    let (sender, receiver) = mpsc::sync_channel(1);
    let app = enabled(state_with_snapshot(with_group(roster())).with_command_sender(sender));
    for (name, mut args) in [
        ("get_group", json!({"extra":1})),
        ("set_group_open", json!({})),
        ("set_group_open", json!({"open":"false"})),
        (
            "set_group_open",
            json!({"open":true,"confirm_disband":true}),
        ),
        ("wait_for", json!({"condition":"group_open"})),
        ("wait_for", json!({"condition":"group_open","open":0})),
        ("invite_to_group", json!({"target":"sILo"})),
        ("invite_to_group", json!({"target":0})),
        ("invite_to_group", json!({"target":3})),
        ("invite_to_group", json!({"target":99})),
        ("invite_to_group", json!({"target":"  "})),
        ("invite_to_group", json!({"target":"A\u{0}ster"})),
        ("invite_to_group", json!({"target":"a".repeat(29)})),
        ("invite_to_group", json!({"target":"é"})),
        (
            "respond_to_group_invite",
            json!({"invitation_id":0,"action":"accept"}),
        ),
        (
            "respond_to_group_invite",
            json!({"invitation_id":7,"action":"ignore"}),
        ),
        ("respond_to_group_invite", json!({"invitation_id":7})),
        ("leave_group", json!({"confirm_disband":"true"})),
        ("leave_group", json!({"leave_open":true})),
        (
            "wait_for",
            json!({"condition":"group_invitation_received","inviter":" "}),
        ),
        (
            "wait_for",
            json!({"condition":"group_member_joined","name":"é".repeat(33)}),
        ),
        (
            "wait_for",
            json!({"condition":"group_member_left","name":"a".repeat(65)}),
        ),
        (
            "wait_for",
            json!({"condition":"group_disbanded","name":"Eidolon"}),
        ),
    ] {
        args["client"] = json!("42");
        if name == "wait_for" {
            args["timeout_ms"] = json!(60);
        }
        let reply = rpc(&app, "tools/call", json!({"name":name,"arguments":args})).await;
        assert!(
            reply["error"].is_object() || reply["result"]["isError"] == true,
            "{args}: {reply}"
        );
        assert_ne!(
            reply["result"]["structuredContent"]["error"]["code"],
            "wait_timeout"
        );
        assert!(receiver.try_recv().is_err(), "{args}");
    }
}

async fn wait_for_group(mut args: Value, updates: Vec<GroupUpdate>) -> Value {
    args["client"] = json!("42");
    args["timeout_ms"] = json!(500);
    wait_during(
        args,
        vec![batch(updates.into_iter().map(StateUpdate::Group).collect())],
    )
    .await
}

#[tokio::test]
async fn group_open_matches_either_known_setting_but_never_guesses_when_unknown() {
    for open in [true, false] {
        let args = json!({"client":"42","condition":"group_open","open":open,"timeout_ms":45});
        for setting in [None, Some(!open), Some(open)] {
            let app = enabled(state_with_snapshot(with_group(GroupState {
                is_group_open: setting,
                ..Default::default()
            })));
            let reply = call(&app, "wait_for", args.clone()).await;
            let data = &reply["structuredContent"];
            if setting == Some(open) {
                assert_eq!(data["is_group_open"], open);
                assert_eq!(data["observation"]["event_sequence"], 2);
            } else {
                assert_eq!(data["error"]["code"], "wait_timeout");
            }
        }
    }
}

#[tokio::test]
async fn group_open_catches_a_brief_confirmed_change_in_a_batch() {
    let update = |open| GroupUpdate::SettingsChanged {
        state: GroupState {
            is_group_open: Some(open),
            ..Default::default()
        },
    };
    let data = wait_for_group(
        json!({"condition":"group_open","open":false}),
        vec![update(true), update(false), update(true)],
    )
    .await;
    assert_eq!(data["is_group_open"], false);
    assert_eq!(data["observation"]["event_sequence"], 4);
}

#[tokio::test]
async fn pending_invitations_and_named_members_are_immediately_actionable() {
    let group = GroupState {
        invitations: vec![invitation(10, "Aster"), invitation(11, "Bramble")],
        ..roster()
    };
    let app = enabled(state_with_snapshot(with_group(group)));
    let invite = call(&app,"wait_for",json!({"client":"42","condition":"group_invitation_received","inviter":"BRAmble","timeout_ms":50})).await;
    let data = &invite["structuredContent"];
    assert_eq!(data["invitation_id"], 11);
    assert_eq!(data["inviter"], "Bramble");
    assert_eq!(data["observation"]["event_sequence"], 2);
    let joined = call(
        &app,
        "wait_for",
        json!({"client":"42","condition":"group_member_joined","name":"EIDOLON","timeout_ms":50}),
    )
    .await;
    assert_eq!(
        joined["structuredContent"]["member"],
        json!({"name":"Eidolon","is_leader":true})
    );
}

#[tokio::test]
async fn invitation_wait_catches_a_prompt_that_already_closed_in_the_same_commit() {
    let wanted = invitation(7, "Eidolon");
    let other = invitation(6, "Aster");
    let one = GroupState {
        invitations: vec![other.clone()],
        ..Default::default()
    };
    let both = GroupState {
        invitations: vec![other.clone(), wanted.clone()],
        ..Default::default()
    };
    let data = wait_for_group(
        json!({"condition":"group_invitation_received","inviter":"eidolon"}),
        vec![
            GroupUpdate::InvitationSent {
                target: "Eidolon".into(),
            },
            GroupUpdate::InvitationReceived {
                invitation: other,
                state: one.clone(),
            },
            GroupUpdate::InvitationReceived {
                invitation: wanted.clone(),
                state: both,
            },
            GroupUpdate::InvitationClosed {
                invitation: wanted,
                reason: GroupInvitationCloseReason::Dismissed,
                state: one.clone(),
            },
        ],
    )
    .await;
    assert_eq!(data["condition"], "group_invitation_received");
    assert_eq!(data["invitation_id"], 7);
    assert_eq!(data["inviter"], "Eidolon");
    assert_eq!(data["observation"]["event_sequence"], 5);
    let reply = routed(
        with_group(one),
        "respond_to_group_invite",
        json!({"client":"42","invitation_id":data["invitation_id"],"action":"accept"}),
        None,
        None,
    )
    .await;
    assert_eq!(reply["error"]["code"], "group_invitation_not_found");
}

#[tokio::test]
async fn first_roster_selects_the_named_player_or_another_member_by_default() {
    for (args, expected) in [
        (json!({"condition":"group_member_joined"}), "Eidolon"),
        (
            json!({"condition":"group_member_joined","name":"silo"}),
            "Silo",
        ),
    ] {
        let data = wait_for_group(
            args,
            vec![
                GroupUpdate::InvitationClosed {
                    invitation: invitation(7, "Eidolon"),
                    reason: GroupInvitationCloseReason::AcceptRequested,
                    state: GroupState::default(),
                },
                GroupUpdate::Joined { state: roster() },
            ],
        )
        .await;
        assert_eq!(data["member"]["name"], expected);
        assert_eq!(data["observation"]["event_sequence"], 4);
    }
}

#[tokio::test]
async fn roster_waits_match_the_exact_member_and_event_before_a_disband() {
    let new_member = member("Aster", false);
    let mut expanded = roster();
    expanded.members.push(new_member.clone());
    let changes = vec![
        GroupUpdate::Joined { state: roster() },
        GroupUpdate::MemberJoined {
            member: new_member.clone(),
            state: expanded,
        },
        GroupUpdate::MemberLeft {
            member: new_member,
            state: roster(),
        },
        GroupUpdate::Disbanded {
            state: GroupState::default(),
        },
    ];
    for (condition, seq) in [("group_member_joined", 4), ("group_member_left", 5)] {
        let data = wait_for_group(
            json!({"condition":condition,"name":"aStEr"}),
            changes.clone(),
        )
        .await;
        assert_eq!(
            data["member"],
            json!({"name":"Aster","is_leader":false}),
            "{data}"
        );
        assert_eq!(data["observation"]["event_sequence"], seq);
    }
    let data = wait_for_group(json!({"condition":"group_disbanded"}), changes).await;
    assert_eq!(data["condition"], "group_disbanded");
    assert_eq!(data["observation"]["event_sequence"], 6);
}

#[tokio::test]
async fn a_static_roster_and_nonmatching_names_do_not_invent_group_events() {
    let app = enabled(state_with_snapshot(with_group(roster())));
    for mut args in [
        json!({"condition":"group_invitation_received"}),
        json!({"condition":"group_member_joined"}),
        json!({"condition":"group_member_joined","name":"Eid"}),
        json!({"condition":"group_member_left","name":"Absent"}),
        json!({"condition":"group_disbanded"}),
    ] {
        args["client"] = json!("42");
        args["timeout_ms"] = json!(15);
        let reply = call(&app, "wait_for", args).await;
        assert_eq!(reply["structuredContent"]["error"]["code"], "wait_timeout");
    }
    let solo = enabled(state_with_snapshot(with_group(GroupState::default())));
    let reply = call(
        &solo,
        "wait_for",
        json!({"client":"42","condition":"group_disbanded","timeout_ms":15}),
    )
    .await;
    assert_eq!(reply["structuredContent"]["error"]["code"], "wait_timeout");
}
