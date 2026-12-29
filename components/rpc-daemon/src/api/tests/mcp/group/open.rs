use super::*;
use crate::commands::CommandCall;

fn solo(open: Option<bool>) -> ModelClientSnapshot {
    with_group(GroupState {
        is_group_open: open,
        ..Default::default()
    })
}

fn executed(command_id: u32, kind: CommandKind, tick: u32) -> CommandStatus {
    CommandStatus {
        command_id,
        kind,
        state: CommandState::Executed,
        enqueued_tick_ms: tick,
        started_tick_ms: Some(tick),
        completed_tick_ms: Some(tick + 10),
        deadline_tick_ms: tick + 1000,
        execution_us: Some(1),
        main_thread_id: Some(1),
        failure: None,
    }
}

struct Client {
    state: ApiState,
    registry: Registry,
    requests: mpsc::Receiver<CommandCall>,
    _events: mpsc::Receiver<DaemonEvent>,
}

impl Client {
    fn new(initial: ModelClientSnapshot) -> (Router, Self) {
        let (tx, requests) = mpsc::sync_channel(4);
        let (events, receiver) = mpsc::channel();
        let (_, registry) = state_and_registry_with_snapshot(initial);
        let state = ApiState::new(registry.snapshot(), Arc::new(FakeLifecycle), events)
            .with_command_sender(tx);
        (
            enabled(state.clone()),
            Self {
                state,
                registry,
                requests,
                _events: receiver,
            },
        )
    }

    async fn next(&self) -> CommandCall {
        let call = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if let Ok(call) = self.requests.try_recv() {
                    return call;
                }
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await
        .expect("missing client request");
        assert_eq!(call.identity, RegistryClientIdentity::from_hello(hello()));
        call
    }

    async fn command(&self, expected: CommandKind, reply: CommandReply) {
        let call = self.next().await;
        assert!(
            matches!(call.operation, ClientOperation::Command(
            CommandOperation::Submit {kind, ..}) if kind == expected),
            "{:?}",
            call.operation
        );
        call.reply.send(reply).unwrap();
    }

    async fn profile(&self, tick: u32) {
        self.command(
            CommandKind::Legend,
            CommandReply::Result(CommandResult::Legend {
                status: executed(tick, CommandKind::Legend, tick),
                marks: vec![],
            }),
        )
        .await;
    }

    async fn refresh(&mut self, tick: u32, mut snapshot: ModelClientSnapshot) {
        self.profile(tick).await;
        let call = self.next().await;
        assert_eq!(
            call.operation,
            ClientOperation::Snapshot(SnapshotFreshness::Fresh)
        );
        snapshot.captured_tick_ms = tick + 15;
        snapshot.updated_tick_ms = tick + 15;
        commit_change(
            &self.state,
            &mut self.registry,
            observations::replacement(snapshot.clone()),
        );
        call.reply
            .send(CommandReply::Snapshot(Box::new(snapshot)))
            .unwrap();
    }

    async fn toggle(&self) {
        let kind = CommandKind::Group(GroupCommand::Toggle);
        self.command(
            kind,
            CommandReply::Result(CommandResult::Status(executed(17, kind, 800))),
        )
        .await;
    }
}

async fn set(app: &Router, open: bool) -> Value {
    call(app, "set_group_open", json!({"client":"silo","open":open})).await
}

#[tokio::test]
async fn setting_twice_uses_server_state_and_only_toggles_once() {
    for open in [true, false] {
        // The retained setting already matches, but a new server read disagrees.
        let (app, mut client) = Client::new(solo(Some(open)));
        let (reply, ()) = tokio::join!(set(&app, open), async {
            client.refresh(600, solo(Some(!open))).await;
            client.toggle().await;
            client.refresh(1900, solo(Some(open))).await;
        });
        let data = &reply["structuredContent"];
        assert_ne!(reply["isError"], true);
        assert_eq!(data["command_id"], 17);
        assert_eq!(data["is_group_open"], open);
        assert_eq!(data["confirmed"], true);
        let read = call(&app, "get_group", json!({"client":"42"})).await;
        assert_eq!(read["structuredContent"]["group"]["is_group_open"], open);
        let (again, ()) = tokio::join!(set(&app, open), client.refresh(3100, solo(Some(open))));
        assert_eq!(again["structuredContent"]["state"], "already_set");
        assert_eq!(again["structuredContent"]["confirmed"], true);
        assert_eq!(again["structuredContent"]["is_group_open"], open);
        assert!(client.requests.try_recv().is_err());
    }
}

#[tokio::test]
async fn stale_profile_after_toggle_requires_a_new_read_without_another_toggle() {
    let (app, mut client) = Client::new(solo(None));
    let (reply, ()) = tokio::join!(set(&app, false), async {
        client.refresh(600, solo(Some(true))).await;
        client.toggle().await;
        client.profile(600).await;
        client.refresh(1900, solo(Some(false))).await;
    });
    assert_eq!(reply["structuredContent"]["confirmed"], true);
    assert!(client.requests.try_recv().is_err());
}

#[tokio::test]
async fn never_toggles_when_the_roster_or_character_is_unsafe() {
    for (initial, code) in [
        (game_snapshot(), "group_unavailable"),
        (with_group(roster()), "already_grouped"),
    ] {
        let (app, client) = Client::new(initial);
        let reply = set(&app, false).await;
        assert_eq!(reply["structuredContent"]["error"]["code"], code);
        assert!(client.requests.try_recv().is_err());
    }
    let mut changed = solo(Some(true));
    changed.character.as_mut().unwrap().id = Some(789);
    for (current, code) in [
        (changed, "group_changed"),
        (with_group(roster()), "already_grouped"),
        (game_snapshot(), "group_unavailable"),
        (solo(None), "group_setting_unknown"),
    ] {
        let (app, mut client) = Client::new(solo(Some(true)));
        let (reply, ()) = tokio::join!(set(&app, false), client.refresh(600, current));
        assert_eq!(reply["structuredContent"]["error"]["code"], code);
        assert!(client.requests.try_recv().is_err());
    }
}

#[tokio::test]
async fn unsuccessful_confirmation_keeps_the_command_id_and_never_retries() {
    for unavailable in [false, true] {
        let (app, mut client) = Client::new(solo(Some(true)));
        let (reply, ()) = tokio::join!(set(&app, false), async {
            client.refresh(600, solo(Some(true))).await;
            client.toggle().await;
            if unavailable {
                client
                    .command(CommandKind::Legend, CommandReply::Unavailable)
                    .await;
            } else {
                client.refresh(1900, solo(Some(true))).await;
            }
        });
        let data = &reply["structuredContent"];
        assert_eq!(reply["isError"], true);
        assert_eq!(data["command_id"], 17);
        assert_eq!(data["confirmed"], false);
        assert_eq!(
            data["is_group_open"],
            if unavailable {
                Value::Null
            } else {
                json!(true)
            }
        );
        assert!(client.requests.try_recv().is_err());
    }
}

#[tokio::test]
async fn rest_toggle_refreshes_group_observations_and_blocks_a_racing_set() {
    let (app, mut client) = Client::new(solo(Some(true)));
    let toggle = Request::post("/clients/42/group/toggle")
        .body(Body::empty())
        .unwrap();
    let wait = call(
        &app,
        "wait_for",
        json!({"client":"42","condition":"group_open","open":false,"timeout_ms":2000}),
    );
    let (response, matched, ()) = tokio::join!(app.clone().oneshot(toggle), wait, async {
        observations::subscribed(&client.state, 1).await;
        client.toggle().await;
        let competing = set(&app, false).await;
        assert_eq!(
            competing["structuredContent"]["error"]["code"],
            "group_busy"
        );
        client.refresh(900, solo(Some(false))).await;
    });
    assert_eq!(response.unwrap().status(), StatusCode::OK);
    assert_eq!(matched["structuredContent"]["is_group_open"], false);
    assert!(client.requests.try_recv().is_err());
}

#[tokio::test]
async fn pending_set_returns_immediately_and_refreshes_only_after_execution() {
    let (app, mut client) = Client::new(solo(Some(false)));
    let (reply, ()) = tokio::join!(set(&app, true), async {
        client.refresh(600, solo(Some(false))).await;
        let kind = CommandKind::Group(GroupCommand::Toggle);
        client.command(kind, accepted(kind)).await;
    });
    assert_eq!(reply["structuredContent"]["state"], "accepted");
    assert_eq!(reply["structuredContent"]["confirmed"], false);
    assert_ne!(reply["isError"], true);
    let query = client.next().await;
    assert!(matches!(
        query.operation,
        ClientOperation::Command(CommandOperation::Query { command_id: 13, .. })
    ));
    query
        .reply
        .send(CommandReply::Result(CommandResult::Status(executed(
            13,
            CommandKind::Group(GroupCommand::Toggle),
            800,
        ))))
        .unwrap();
    client.refresh(1900, solo(Some(true))).await;
    assert!(client.requests.try_recv().is_err());
}
