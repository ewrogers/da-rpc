use super::{
    super::commands::bulletin_snapshot,
    observations::{batch, replacement, subscribed, wait_during},
    *,
};
use darpc_model::{BulletinCompose, BulletinEntry, BulletinOperation, BulletinUpdate};
use darpc_protocol::BulletinNavigation;

fn mailbox() -> ModelBulletinSection {
    ModelBulletinSection {
        id: 0,
        name: "Mail".into(),
        kind: ModelBulletinSectionKind::Mailbox,
        source: ModelBulletinSource::Mail,
    }
}

fn page(view: ModelBulletinView) -> ModelBulletinState {
    ModelBulletinState {
        revision: 7,
        pending: None,
        last_operation_result: None,
        can_go_back: true,
        can_go_forward: true,
        view,
    }
}

fn sections() -> ModelBulletinState {
    page(ModelBulletinView::Sections {
        heading: "Boards".into(),
        sections: vec![mailbox()],
        selected_section_id: Some(0),
        viewport: ModelBulletinViewport {
            position: 0,
            maximum: 0,
        },
        truncated: false,
    })
}

fn mail(id: i16) -> ModelBulletinState {
    page(ModelBulletinView::Entry {
        section: mailbox(),
        entry: BulletinEntry {
            id,
            author: "Aster".into(),
            subject: "Market".into(),
            body: "Private message".into(),
            flags: Some(3),
            month: 2,
            day: 1,
            navigation_flags: 9,
            unknown_before_id: 12,
        },
        viewport: ModelBulletinViewport {
            position: 1,
            maximum: 2,
        },
    })
}

fn active(state: ModelBulletinState) -> ModelClientSnapshot {
    ModelClientSnapshot {
        active_bulletin: Some(state),
        ..game_snapshot()
    }
}

#[tokio::test]
async fn bulletin_waits_match_current_state_without_exposing_text_or_replaying_a_change() {
    let app = enabled(state_with_snapshot(active(mail(-2))));
    for mut args in [
        json!({"condition":"bulletin_opened"}),
        json!({"condition":"bulletin_changed","revision":6,"view":"entry","section_id":0,"entry_id":-2}),
    ] {
        args["client"] = json!("42");
        args["timeout_ms"] = json!(100);
        let reply = call(&app, "wait_for", args).await;
        let data = &reply["structuredContent"];
        assert_eq!(data["bulletin_revision"], 7, "{reply}");
        assert_eq!(data["entry_id"], -2);
        assert_eq!(data["view"], "entry");
        assert_eq!(data["section_id"], 0);
        assert!(!reply.to_string().contains("Private message"));
        assert!(!reply.to_string().contains("Market"));
    }
    for mut args in [
        json!({"condition":"bulletin_changed"}),
        json!({"condition":"bulletin_changed","revision":7}),
        json!({"condition":"bulletin_changed","revision":6,"entry_id":4}),
        json!({"condition":"bulletin_closed"}),
    ] {
        args["client"] = json!("42");
        args["timeout_ms"] = json!(35);
        let reply = call(&app, "wait_for", args).await;
        assert_eq!(reply["structuredContent"]["error"]["code"], "wait_timeout");
    }
    let closed = call(
        &enabled(state()),
        "wait_for",
        json!({"client":"42","condition":"bulletin_closed","timeout_ms":100}),
    )
    .await;
    assert_eq!(closed["structuredContent"]["condition"], "bulletin_closed");
}

#[tokio::test]
async fn waits_preserve_order_across_a_batch_and_skip_pending_and_unrelated_entries() {
    let mut pending = mail(-2);
    pending.revision = 8;
    pending.pending = Some(BulletinOperation::OpenEntry);
    let mut other = mail(4);
    other.revision = 9;
    let mut target = mail(-2);
    target.revision = 10;
    let mut later = target.clone();
    later.revision = 11;
    let updates = [
        BulletinUpdate::Opened(sections()),
        BulletinUpdate::Changed(pending),
        BulletinUpdate::Changed(other),
        BulletinUpdate::Changed(target),
        BulletinUpdate::Changed(later.clone()),
        BulletinUpdate::Closed { previous: later },
    ];
    for (args, sequence, revision) in [
        (
            json!({"client":"42","condition":"bulletin_opened","timeout_ms":500}),
            3,
            7,
        ),
        (
            json!({"client":"42","condition":"bulletin_changed","timeout_ms":500}),
            5,
            9,
        ),
        (
            json!({"client":"42","condition":"bulletin_changed","view":"entry","section_id":0,"entry_id":-2,"revision":7,"timeout_ms":500}),
            6,
            10,
        ),
    ] {
        let data = wait_during(
            args,
            vec![batch(
                updates.iter().cloned().map(StateUpdate::Bulletin).collect(),
            )],
        )
        .await;
        assert_eq!(data["observation"]["event_sequence"], sequence, "{data}");
        assert_eq!(data["bulletin_revision"], revision);
    }
    let (state, mut registry) = state_and_registry_with_snapshot(active(mail(5)));
    let app = enabled(state.clone());
    let (closed, ()) = tokio::join!(
        call(
            &app,
            "wait_for",
            json!({"client":"42","condition":"bulletin_closed","timeout_ms":500})
        ),
        async {
            subscribed(&state, 1).await;
            commit_change(
                &state,
                &mut registry,
                batch(vec![
                    StateUpdate::Bulletin(BulletinUpdate::Closed { previous: mail(5) }),
                    StateUpdate::Bulletin(BulletinUpdate::Opened(sections())),
                ]),
            );
        }
    );
    assert_eq!(
        closed["structuredContent"]["observation"]["event_sequence"],
        3
    );
    assert!(!closed.to_string().contains("Private message"));
    assert_eq!(state.published_events.receiver_count(), 0);
}

#[tokio::test]
async fn replacement_snapshots_match_only_after_the_requested_page_is_ready() {
    let mut pending = mail(-2);
    pending.pending = Some(BulletinOperation::OpenEntry);
    let mut ready = mail(-2);
    ready.revision = 8;
    let data = wait_during(
        json!({"client":"42","condition":"bulletin_changed","revision":6,"view":"entry","entry_id":-2,"timeout_ms":500}),
        vec![replacement(active(pending)),replacement(active(ready))],
    ).await;
    assert_eq!(data["bulletin_revision"], 8, "{data}");
}

async fn read(snapshot: ModelClientSnapshot, full: bool) -> Value {
    let mut args = json!({"client":"silo"});
    if full {
        args["detail"] = json!("full");
    }
    routed(
        snapshot,
        "get_bulletin",
        args,
        Some(SnapshotFreshness::Recent),
        None,
    )
    .await
}

#[tokio::test]
async fn compact_reads_keep_navigation_fields_and_only_full_reads_show_message_bodies() {
    let closed = read(game_snapshot(), false).await;
    assert_eq!(closed["bulletin"], Value::Null);
    assert_eq!(closed["observation"]["pid"], 42);
    let list = read(active(sections()), false).await;
    let view = &list["bulletin"]["view"];
    assert_eq!(
        view["sections"],
        json!([{"id":0,"name":"Mail","kind":"mailbox"}])
    );
    assert_eq!(view["selected_section_id"], 0);
    let board = read(bulletin_snapshot(), false).await;
    let state = &board["bulletin"];
    assert_eq!(state["revision"], 12);
    assert_eq!(state["can_go_back"], true);
    assert_eq!(
        state["view"]["entries"],
        json!([{"id":4280,"author":"Town Crier","subject":"Festival"}])
    );
    assert_eq!(state["view"]["pagination"], "ready");
    assert_eq!(state["view"]["truncated"], false);
    assert_eq!(state["view"]["viewport"]["maximum"], 9);
    let detail = read(bulletin_snapshot(), true).await;
    assert_eq!(detail["bulletin"]["view"]["entries"][0]["flags"], 1);

    let opened = active(mail(-2));
    let compact = read(opened.clone(), false).await;
    assert_eq!(
        compact["bulletin"]["view"]["entry"],
        json!({"id":-2,"author":"Aster","subject":"Market"})
    );
    assert!(!compact.to_string().contains("Private message"));
    let full = read(opened.clone(), true).await;
    let entry = &full["bulletin"]["view"]["entry"];
    assert_eq!(entry["body"], "Private message");
    assert_eq!(entry["unknown_before_id"], 12);
    let app = enabled(state_with_snapshot(opened));
    let snapshot = call(&app, "get_snapshot", json!({"client":"42"})).await;
    assert_eq!(snapshot["structuredContent"]["bulletin_open"], true);
    assert!(!snapshot.to_string().contains("Private message"));
    assert!(!snapshot.to_string().contains("Market"));
}

#[tokio::test]
async fn neither_detail_mode_exposes_an_unsent_draft() {
    let board = BulletinCompose::BoardPost {
        section: ModelBulletinSection {
            kind: ModelBulletinSectionKind::Board,
            id: 4,
            name: "News".into(),
            source: ModelBulletinSource::Global,
        },
        author: "Secret author".into(),
        subject: "Secret subject".into(),
        body: "Secret draft".into(),
    };
    let letter = BulletinCompose::PlayerMail {
        mailbox: mailbox(),
        recipient: "Secret recipient".into(),
        recipient_editable: true,
        subject: "Secret subject".into(),
        body: "Secret draft".into(),
    };
    for (draft, kind) in [(board, "board_post"), (letter, "player_mail")] {
        let snapshot = active(page(ModelBulletinView::Compose(draft)));
        for full in [false, true] {
            let data = read(snapshot.clone(), full).await;
            assert_eq!(data["bulletin"]["view"]["type"], kind);
            assert!(!data.to_string().contains("Secret"));
        }
    }
}

async fn action(
    snapshot: ModelClientSnapshot,
    tool: &str,
    mut args: Value,
    expected: BulletinAction,
) {
    let revision = snapshot.active_bulletin.as_ref().map_or(0, |s| s.revision);
    args["client"] = json!("42");
    if tool != "open_bulletin" {
        args["revision"] = json!(revision);
    }
    routed(
        snapshot,
        tool,
        args,
        Some(SnapshotFreshness::Fresh),
        Some(CommandKind::Bulletin(BulletinCommand {
            revision,
            action: expected,
        })),
    )
    .await;
}

#[tokio::test]
async fn open_and_close_use_the_right_revision_and_recheck_the_live_session() {
    action(
        game_snapshot(),
        "open_bulletin",
        json!({}),
        BulletinAction::Open(BulletinOpen::ServerList),
    )
    .await;
    action(
        game_snapshot(),
        "open_bulletin",
        json!({"x":0,"y":79}),
        BulletinAction::Open(BulletinOpen::WorldTile { x: 0, y: 79 }),
    )
    .await;
    action(
        active(mail(5)),
        "close_bulletin",
        json!({}),
        BulletinAction::Close,
    )
    .await;
    for (tool, args) in [
        ("close_bulletin", json!({"client":"42","revision":7})),
        (
            "navigate_bulletin",
            json!({"client":"42","revision":7,"action":"open_section","section_id":0}),
        ),
    ] {
        let error = routed_with_snapshot(
            active(sections()),
            tool,
            args,
            Some((SnapshotFreshness::Fresh, bulletin_snapshot())),
            None,
        )
        .await;
        assert_eq!(error["error"]["code"], "stale_bulletin");
    }
}

#[tokio::test]
async fn navigation_uses_section_and_entry_ids_including_zero_and_signed_values() {
    for (name, expected) in [
        (
            "open_section",
            BulletinAction::OpenSection { section_id: 0 },
        ),
        (
            "select_section",
            BulletinAction::SelectSection { section_id: 0 },
        ),
    ] {
        action(
            active(sections()),
            "navigate_bulletin",
            json!({"action":name,"section_id":0}),
            expected,
        )
        .await;
    }
    for (name, expected) in [
        ("open_entry", BulletinAction::OpenEntry { entry_id: -2 }),
        ("select_entry", BulletinAction::SelectEntry { entry_id: -2 }),
    ] {
        let mut list = bulletin_snapshot();
        if let ModelBulletinView::Entries { entries, .. } =
            &mut list.active_bulletin.as_mut().unwrap().view
        {
            entries[0].id = -2;
        }
        action(
            list,
            "navigate_bulletin",
            json!({"action":name,"entry_id":-2}),
            expected,
        )
        .await;
    }
    action(
        bulletin_snapshot(),
        "navigate_bulletin",
        json!({"action":"load_older"}),
        BulletinAction::LoadOlder,
    )
    .await;
    action(
        bulletin_snapshot(),
        "navigate_bulletin",
        json!({"action":"scroll","position":9}),
        BulletinAction::Scroll { position: 9 },
    )
    .await;
    for (name, direction) in [
        ("back", BulletinNavigation::Back),
        ("forward", BulletinNavigation::Forward),
        ("next_entry", BulletinNavigation::NextEntry),
        ("previous_entry", BulletinNavigation::PreviousEntry),
    ] {
        action(
            active(mail(2)),
            "navigate_bulletin",
            json!({"action":name}),
            BulletinAction::Navigate(direction),
        )
        .await;
    }
}

#[tokio::test]
async fn invalid_or_pending_navigation_does_not_submit_a_command() {
    let mut exhausted = bulletin_snapshot();
    if let ModelBulletinView::Entries { pagination, .. } =
        &mut exhausted.active_bulletin.as_mut().unwrap().view
    {
        *pagination = ModelBulletinPagination::Exhausted;
    }
    let mut pending = bulletin_snapshot();
    pending.active_bulletin.as_mut().unwrap().pending = Some(BulletinOperation::OpenEntry);
    for (snapshot, mut args, code) in [
        (
            game_snapshot(),
            json!({"action":"back"}),
            "bulletin_unavailable",
        ),
        (pending, json!({"action":"back"}), "bulletin_pending"),
        (
            exhausted,
            json!({"action":"load_older"}),
            "invalid_bulletin_action",
        ),
        (
            bulletin_snapshot(),
            json!({"action":"open_entry","entry_id":1}),
            "invalid_bulletin_action",
        ),
        (
            bulletin_snapshot(),
            json!({"action":"select_section","section_id":4}),
            "invalid_bulletin_action",
        ),
        (
            bulletin_snapshot(),
            json!({"action":"forward"}),
            "invalid_bulletin_action",
        ),
        (
            bulletin_snapshot(),
            json!({"action":"scroll","position":10}),
            "invalid_bulletin_action",
        ),
        (
            bulletin_snapshot(),
            json!({"action":"next_entry"}),
            "invalid_bulletin_action",
        ),
    ] {
        args["client"] = json!("42");
        args["revision"] = json!(12);
        let reply = routed(
            snapshot,
            "navigate_bulletin",
            args,
            Some(SnapshotFreshness::Fresh),
            None,
        )
        .await;
        assert_eq!(reply["error"]["code"], code, "{reply}");
    }
    for (snapshot, args, code) in [
        (
            game_snapshot(),
            json!({"client":"42","x":0,"y":80}),
            "invalid_destination",
        ),
        (
            bulletin_snapshot(),
            json!({"client":"42"}),
            "bulletin_already_open",
        ),
    ] {
        let reply = routed(
            snapshot,
            "open_bulletin",
            args,
            Some(SnapshotFreshness::Fresh),
            None,
        )
        .await;
        assert_eq!(reply["error"]["code"], code);
    }
}

#[tokio::test]
async fn malformed_and_mutating_requests_never_reach_the_command_router() {
    let (sender, receiver) = mpsc::sync_channel(1);
    let app = enabled(state().with_command_sender(sender));
    for (tool, mut args) in [
        ("open_bulletin", json!({"x":1})),
        ("open_bulletin", json!({"x":-1,"y":2})),
        ("open_bulletin", json!({"revision":2})),
        ("get_bulletin", json!({"detail":"raw"})),
        ("close_bulletin", json!({"revision":0})),
        ("navigate_bulletin", json!({"action":"back"})),
        (
            "navigate_bulletin",
            json!({"revision":1,"action":"open_entry","entry_id":32768}),
        ),
        (
            "navigate_bulletin",
            json!({"revision":1,"action":"open_section","section_id":65536}),
        ),
        (
            "navigate_bulletin",
            json!({"revision":1,"action":"open_entry","entry_id":1,"section_id":2}),
        ),
        (
            "navigate_bulletin",
            json!({"revision":1,"action":"load_older","entry_id":1}),
        ),
        (
            "navigate_bulletin",
            json!({"revision":1,"action":"submit_compose"}),
        ),
        (
            "navigate_bulletin",
            json!({"revision":1,"action":"delete_entry","entry_id":1}),
        ),
        (
            "navigate_bulletin",
            json!({"revision":1,"action":"begin_player_mail"}),
        ),
        (
            "wait_for",
            json!({"condition":"bulletin_changed","revision":0}),
        ),
        (
            "wait_for",
            json!({"condition":"bulletin_changed","view":"sections","section_id":0}),
        ),
        (
            "wait_for",
            json!({"condition":"bulletin_changed","view":"entries","entry_id":1}),
        ),
        (
            "wait_for",
            json!({"condition":"bulletin_changed","view":"bad"}),
        ),
        (
            "wait_for",
            json!({"condition":"bulletin_closed","entry_id":1}),
        ),
    ] {
        args["client"] = json!("42");
        if tool == "wait_for" {
            args["timeout_ms"] = json!(50);
        }
        let response = rpc(&app, "tools/call", json!({"name":tool,"arguments":args})).await;
        assert!(
            response["error"].is_object() || response["result"]["isError"] == true,
            "{args}: {response}"
        );
        assert_ne!(
            response["result"]["structuredContent"]["error"]["code"], "wait_timeout",
            "{args}"
        );
        assert!(receiver.try_recv().is_err(), "{args}");
    }
}
