mod follow;
mod loot;
mod melee;
mod routes;
mod saved_routes;
mod terrain;
mod waypoints;

use super::*;
use crate::commands::CommandCall;
use darpc_model::{
    ActionSource, ActionUpdate, LocationUpdate, MapChange, MovementStopReason, MovementUpdate,
    WalkMode,
};

const OURS: ActionSource = ActionSource::Command { command_id: 13 };
const HERE: ModelTilePosition = ModelTilePosition { x: 11, y: 22 };
const DOOR: ModelTilePosition = ModelTilePosition { x: 12, y: 22 };

fn idle() -> ModelClientSnapshot {
    let mut current = game_snapshot();
    current.dialog = None;
    current.active_field_map = None;
    current.planned_route = None;
    current
}

fn arrived(id: u32, x: i32, y: i32) -> StateUpdate {
    StateUpdate::Location(LocationUpdate {
        x,
        y,
        map: Some(MapChange {
            id,
            name: Some(format!("Map {id}")),
            width: 100,
            height: 80,
        }),
    })
}

fn started() -> StateUpdate {
    StateUpdate::Movement(MovementUpdate::Started {
        source: OURS,
        current: HERE,
        destination: Some(DOOR),
    })
}

fn planned() -> StateUpdate {
    StateUpdate::PlannedRoute(darpc_model::PlannedRoute {
        source: OURS,
        generation: 1,
        tiles: vec![HERE, DOOR],
    })
}

fn obstruction(source: ActionSource) -> StateUpdate {
    StateUpdate::Movement(MovementUpdate::Obstructed {
        source,
        map_id: 3001,
        current: HERE,
        attempted: DOOR,
        direction: ModelDirection::East,
        destination: Some(DOOR),
        mode: WalkMode::ExactRoute,
    })
}

fn step(map_id: u32) -> WalkTarget {
    WalkTarget::Route(
        WalkRoute::new(
            map_id,
            &[RouteTile { x: 11, y: 22 }, RouteTile { x: 12, y: 22 }],
        )
        .unwrap(),
    )
}

struct Client {
    app: Router,
    state: ApiState,
    registry: Registry,
    requests: mpsc::Receiver<CommandCall>,
    _events: mpsc::Receiver<DaemonEvent>,
}

impl Client {
    fn new() -> Self {
        let (state, registry) = state_and_registry_with_snapshot(idle());
        let (sender, requests) = mpsc::sync_channel(8);
        let (events, _events) = mpsc::channel();
        let state = ApiState { events, ..state }.with_command_sender(sender);
        let app = enabled(state.clone());
        Self {
            app,
            state,
            registry,
            requests,
            _events,
        }
    }
    fn snapshot(&self) -> ModelClientSnapshot {
        self.state.snapshot().clients[0]
            .game_snapshot
            .as_deref()
            .unwrap()
            .clone()
    }
    fn commit(&mut self, updates: Vec<StateUpdate>) {
        let mut snapshot = self.snapshot();
        let events = updates
            .into_iter()
            .map(|update| {
                snapshot.event_sequence += 1;
                snapshot.revision += 1;
                snapshot.updated_tick_ms += 5;
                StateEvent {
                    sequence: snapshot.event_sequence,
                    revision: snapshot.revision,
                    tick_ms: snapshot.updated_tick_ms,
                    update,
                }
            })
            .collect();
        commit_change(
            &self.state,
            &mut self.registry,
            ConnectionEvent::StateEvents {
                pid: 42,
                identity: RegistryClientIdentity::from_hello(hello()),
                events,
            },
        );
    }
    async fn receive(&self) -> CommandCall {
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(request) = self.requests.try_recv() {
                    return request;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("No command received")
    }
    async fn refresh(&self) {
        let request = self.receive().await;
        assert_eq!(
            request.operation,
            ClientOperation::Snapshot(SnapshotFreshness::Fresh)
        );
        request
            .reply
            .send(CommandReply::Snapshot(Box::new(self.snapshot())))
            .unwrap();
    }
    async fn walk(&self, expected: WalkTarget) {
        self.refresh().await;
        self.accept_walk(expected).await;
    }
    async fn accept_walk(&self, expected: WalkTarget) {
        let request = self.receive().await;
        let kind = CommandKind::Walk(expected);
        assert!(matches!(request.operation,
                ClientOperation::Command(CommandOperation::Submit { kind: actual, .. }) if actual == kind));
        request.reply.send(accepted(kind)).unwrap();
    }
    async fn tool(&self, name: &str, mut args: Value) -> Value {
        args["client"] = json!("42");
        let result = call(&self.app, name, args).await;
        result["structuredContent"].clone()
    }
    async fn probe(&mut self, map: u32, updates: Vec<StateUpdate>) -> Value {
        let app = self.app.clone();
        let (result, ()) = tokio::join!(
            call(
                &app,
                "record_map_exit",
                json!({"client":"42","action":"probe","map_id":map,"x":12,"y":22})
            ),
            async {
                self.walk(step(map)).await;
                self.commit(updates);
            }
        );
        result["structuredContent"].clone()
    }
    async fn confirm(&self, id: &Value, map: u32) -> Value {
        self.tool(
            "record_map_exit",
            json!({"action":"confirm","probe_id":id,"arrival_map_id":map}),
        )
        .await
    }
    async fn learn(&mut self, from: u32, to: u32) {
        let probe = self.probe(from, vec![started(), arrived(to, 11, 22)]).await;
        assert_eq!(probe["state"], "pending_confirmation", "{probe}");
        let saved = self.confirm(&probe["probe_id"], to).await;
        assert_eq!(saved["state"], "recorded", "{saved}");
    }
    async fn outcome(&self, kind: &str, id: &Value) -> Value {
        self.tool(
            "wait_for",
            json!({"condition":kind,"travel_id":id,"timeout_ms":800}),
        )
        .await
    }
}

#[tokio::test]
async fn a_teleport_during_normal_play_never_creates_an_exit() {
    let mut client = Client::new();
    client.commit(vec![arrived(3002, 4, 5)]);
    let entered = client
        .tool(
            "wait_for",
            json!({"condition":"map_entered","name":"MAP 3002","map_id":3002,"timeout_ms":250}),
        )
        .await;
    assert_eq!(entered["x"], 4, "{entered}");
    assert_eq!(entered["y"], 5);
    let data = client.tool("get_map_exits", json!({"map_id":3001})).await;
    assert_eq!(data["exits"], json!([]));
    assert_eq!(
        client.confirm(&json!(1), 3002).await["error"]["code"],
        "stale_probe"
    );
    assert!(client.requests.try_recv().is_err());
}

#[tokio::test]
async fn a_probe_must_be_confirmed_by_id_at_its_landing_and_never_implies_a_return() {
    let mut client = Client::new();
    let probe = client
        .probe(
            3001,
            vec![
                planned(),
                StateUpdate::Location(LocationUpdate {
                    x: DOOR.x,
                    y: DOOR.y,
                    map: None,
                }),
                arrived(3002, 4, 5),
            ],
        )
        .await;
    assert_eq!(probe["state"], "pending_confirmation", "{probe}");
    let id = &probe["probe_id"];
    assert_eq!(
        client.tool("get_map_exits", json!({"map_id":3001})).await["exits"],
        json!([])
    );
    assert_eq!(
        client.confirm(id, 3003).await["error"]["code"],
        "stale_probe"
    );
    let saved = client.confirm(id, 3002).await;
    assert_eq!(saved["state"], "recorded", "{saved}");
    assert_eq!(
        client.confirm(id, 3002).await["error"]["code"],
        "stale_probe"
    );
    let ready = client
        .tool(
            "wait_for",
            json!({"condition":"map_exit_recorded","probe_id":id,"timeout_ms":250}),
        )
        .await;
    assert_eq!(ready["gateway"], probe["gateway"], "{ready}");
    assert_eq!(
        ready["gateway"]["exit"],
        json!({"map_id":3001,"x":12,"y":22})
    );
    assert_eq!(
        ready["gateway"]["arrival"],
        json!({"map_id":3002,"x":4,"y":5})
    );
    let list = client.tool("get_map_exits", json!({"map_id":3001})).await;
    assert_eq!(list["exits"], json!([probe["gateway"]]));
    assert_eq!(
        client.tool("get_map_exits", json!({})).await["exits"],
        json!([])
    );
    let reverse = client.tool("plan_travel", json!({"map_id":3001})).await;
    assert_eq!(reverse["error"]["code"], "no_travel_route");
}

#[tokio::test]
async fn probes_reject_item_use_spell_casts_unrelated_walks_and_unattributed_warps() {
    for (updates, reason) in [
        (vec![], "unverified_exit"),
        (vec![planned()], "unverified_exit"),
        (
            vec![StateUpdate::Movement(MovementUpdate::Started {
                source: OURS,
                current: ModelTilePosition { x: 9, y: 22 },
                destination: Some(DOOR),
            })],
            "travel_interrupted",
        ),
        (
            vec![
                started(),
                StateUpdate::Action(ActionUpdate::ItemUsed { slot: 1 }),
            ],
            "travel_interrupted",
        ),
        (
            vec![
                started(),
                StateUpdate::Ability(AbilityUpdate::SpellBegin {
                    slot: 2,
                    total_lines: 1,
                }),
            ],
            "travel_interrupted",
        ),
        (
            vec![
                started(),
                StateUpdate::Ability(AbilityUpdate::SpellCast {
                    slot: 3,
                    arguments: ModelSpellCastArguments::None,
                }),
            ],
            "travel_interrupted",
        ),
        (
            vec![StateUpdate::Movement(MovementUpdate::Started {
                source: ActionSource::Client,
                current: HERE,
                destination: Some(DOOR),
            })],
            "travel_interrupted",
        ),
        (
            vec![StateUpdate::Movement(MovementUpdate::Started {
                source: ActionSource::Command { command_id: 14 },
                current: HERE,
                destination: Some(DOOR),
            })],
            "travel_interrupted",
        ),
        (vec![started(), obstruction(OURS)], "walking_obstructed"),
        (
            vec![
                started(),
                StateUpdate::Location(LocationUpdate {
                    x: 7,
                    y: 9,
                    map: None,
                }),
            ],
            "travel_interrupted",
        ),
    ] {
        let mut client = Client::new();
        let mut events = updates;
        events.push(arrived(3002, 5, 6));
        let data = client.probe(3001, events).await;
        assert_eq!(data["error"]["code"], reason, "{data}");
        assert_eq!(
            client.tool("get_map_exits", json!({"map_id":3001})).await["exits"],
            json!([])
        );
    }
}

#[tokio::test]
async fn plans_and_executes_two_crossings_and_a_final_walk() {
    let mut client = Client::new();
    client.learn(3001, 3002).await;
    client.learn(3002, 3003).await;
    client.commit(vec![arrived(3001, 7, 22)]);
    let args = json!({"map_id":3003,"x":13,"y":22});
    let plan = client.tool("plan_travel", args.clone()).await;
    assert_eq!(plan["gateways"].as_array().unwrap().len(), 2);
    assert!(client.requests.try_recv().is_err());
    let trip = client.tool("travel_to", args).await;
    assert_eq!(trip["plan"], plan, "{trip}");
    client
        .walk(WalkTarget::Destination {
            x: HERE.x,
            y: HERE.y,
        })
        .await;
    client.commit(vec![StateUpdate::Movement(MovementUpdate::Stopped {
        source: OURS,
        current: HERE,
        destination: Some(HERE),
        reached_destination: Some(true),
        reason: MovementStopReason::Completed,
    })]);
    client.refresh().await;
    for map in [3001, 3002] {
        client.walk(step(map)).await;
        client.commit(vec![started(), arrived(map + 1, 11, 22)]);
    }
    client.walk(WalkTarget::Destination { x: 13, y: 22 }).await;
    let status = client.status().await;
    assert_eq!(status["phase"], "walking_to_destination");
    assert_eq!(status["current_leg"], 3);
    assert_eq!(status["completed_legs"], 2);
    assert_eq!(status["remaining_crossings"], 0);
    for leg in [1, 2] {
        let prior = client.tool("wait_for",json!({"condition":"travel_leg_completed","leg":leg,"travel_id":trip["travel_id"],"timeout_ms":200})).await;
        assert_eq!(prior["position"]["map_id"], 3001 + leg, "{prior}");
        assert_eq!(prior["remaining_crossings"], 2 - leg);
    }
    let end = ModelTilePosition { x: 13, y: 22 };
    client.commit(vec![StateUpdate::Movement(MovementUpdate::Stopped {
        source: OURS,
        current: end,
        destination: Some(end),
        reached_destination: Some(true),
        reason: MovementStopReason::Completed,
    })]);
    client.refresh().await;
    let done = client.outcome("travel_completed", &trip["travel_id"]).await;
    assert_eq!(
        done["position"],
        json!({"map_id":3003,"x":13,"y":22}),
        "{done}"
    );
    assert_eq!(done["travel_id"], trip["travel_id"]);
    let last = client.tool("wait_for",json!({"condition":"travel_leg_completed","travel_id":trip["travel_id"],"leg":3,"timeout_ms":200})).await;
    assert_eq!(last["position"], done["position"]);
    assert!(last["gateway"].is_null());
    assert_eq!(client.status().await["completed_legs"], 3);
}

#[tokio::test]
async fn wrong_landing_fails_before_another_command_and_does_not_replace_the_gate() {
    let mut client = Client::new();
    client.learn(3001, 3002).await;
    client.commit(vec![arrived(3001, 11, 22)]);
    let trip = client
        .tool("travel_to", json!({"map_id":3002,"x":55,"y":24}))
        .await;
    client.walk(step(3001)).await;
    client.commit(vec![started(), arrived(3002, 12, 22)]);
    let failed = client.outcome("travel_failed", &trip["travel_id"]).await;
    assert_eq!(failed["reason"], "unexpected_landing", "{failed}");
    assert_eq!(client.status().await["state"], "failed");
    for kind in [
        "travel_leg_completed",
        "travel_cancelled",
        "travel_waiting_at_exit",
    ] {
        assert_eq!(
            client.outcome(kind, &trip["travel_id"]).await["error"]["code"],
            "travel_failed"
        );
    }
    let opposite = client.outcome("travel_completed", &trip["travel_id"]).await;
    assert_eq!(opposite["error"]["code"], "travel_failed", "{opposite}");
    assert!(client.requests.try_recv().is_err());
    assert_eq!(
        client.tool("get_map_exits", json!({"map_id":3001})).await["exits"][0]["arrival"]["x"],
        11
    );
}

#[tokio::test]
async fn obstruction_wait_keeps_the_matching_command_and_attempted_tile() {
    let result = observations::wait_during(
        json!({"client":"42","condition":"walking_obstructed","command_id":13,"timeout_ms":500}),
        vec![observations::batch(vec![
            obstruction(ActionSource::Client),
            obstruction(OURS),
            started(),
        ])],
    )
    .await;
    assert_eq!(
        result["source"],
        json!({"kind":"command","command_id":13}),
        "{result}"
    );
    assert_eq!(result["observation"]["event_sequence"], 4);
    assert_eq!(result["attempted"], json!({"x":12,"y":22}));
    assert_eq!(result["mode"], "exact_route");
}

#[tokio::test]
async fn field_destination_wait_checks_both_filters_and_requires_an_unselected_panel() {
    let args = json!({"client":"42","condition":"field_destination_available","name":"mileth","map_id":100,"timeout_ms":50});
    let data = routed(game_snapshot(), "wait_for", args.clone(), None, None).await;
    assert_eq!(data["field_map_revision"], 11, "{data}");
    assert_eq!(data["destination_index"], 0);
    assert_eq!(data["x"], 10);
    assert_eq!(data["y"], 20);
    let mut wrong = args.clone();
    wrong["map_id"] = json!(101);
    let mut submitted = game_snapshot();
    submitted.active_field_map.as_mut().unwrap().selection = Some(darpc_model::FieldMapSelection {
        destination_index: 0,
    });
    for (snapshot, args) in [(submitted, args), (game_snapshot(), wrong)] {
        let data = routed(snapshot, "wait_for", args, None, None).await;
        assert_eq!(data["error"]["code"], "wait_timeout", "{data}");
    }
}

#[tokio::test]
async fn invalid_probes_targets_and_wait_filters_never_dispatch() {
    for (tool, args) in [
        (
            "record_map_exit",
            json!({"action":"probe","map_id":3001,"x":12,"y":23}),
        ),
        (
            "record_map_exit",
            json!({"action":"probe","map_id":3002,"x":12,"y":22}),
        ),
        (
            "record_map_exit",
            json!({"action":"confirm","probe_id":0,"arrival_map_id":3001}),
        ),
        (
            "record_map_exit",
            json!({"action":"probe","map_id":3001,"x":12,"y":22,"arrival_map_id":3002}),
        ),
        ("plan_travel", json!({"map_id":3001,"y":1})),
        ("travel_to", json!({"map_id":3001,"x":65535,"y":0})),
        ("wait_for", json!({"condition":"map_entered"})),
        (
            "wait_for",
            json!({"condition":"field_destination_available","name":"  "}),
        ),
        (
            "wait_for",
            json!({"condition":"travel_completed","travel_id":0}),
        ),
        (
            "wait_for",
            json!({"condition":"travel_failed","probe_id":3}),
        ),
        (
            "wait_for",
            json!({"condition":"map_exit_recorded","travel_id":3}),
        ),
        (
            "wait_for",
            json!({"condition":"walking_obstructed","command_id":0}),
        ),
    ] {
        rejected(idle(), tool, args).await;
    }
}

#[tokio::test]
async fn stop_walking_cancels_the_only_active_trip_for_that_client() {
    let client = Client::new();
    let args = json!({"map_id":3001,"x":20,"y":22});
    let trip = client.tool("travel_to", args.clone()).await;
    client.walk(WalkTarget::Destination { x: 20, y: 22 }).await;
    let blocked = client
        .tool(
            "walk_route",
            json!({"map_id":3001,"tiles":[{"x":11,"y":22},{"x":12,"y":22}]}),
        )
        .await;
    assert_eq!(blocked["error"]["code"], "travel_busy");
    let busy = client.tool("travel_to", args).await;
    assert_eq!(busy["error"]["code"], "travel_busy", "{busy}");
    let (stop, ()) = tokio::join!(client.tool("stop_walking", json!({})), async {
        let request = client.receive().await;
        let kind = CommandKind::Walk(WalkTarget::Cancel);
        assert!(
            matches!(request.operation, ClientOperation::Command(CommandOperation::Submit { kind:actual,.. }) if actual == kind)
        );
        request.reply.send(accepted(kind)).unwrap();
    });
    assert_eq!(stop["state"], "accepted", "{stop}");
    let failed = client.outcome("travel_failed", &trip["travel_id"]).await;
    assert_eq!(failed["reason"], "travel_cancelled", "{failed}");
    let cancelled = client.outcome("travel_cancelled", &trip["travel_id"]).await;
    assert_eq!(cancelled["condition"], "travel_cancelled", "{cancelled}");
    let status = client.status().await;
    assert_eq!(status["state"], "cancelled");
    assert_eq!(status["completed_legs"], 0);
    assert_eq!(status["error"]["reason"], "travel_cancelled");
    assert!(client.requests.try_recv().is_err());
}

#[tokio::test]
async fn moving_away_invalidates_a_pending_review() {
    let mut client = Client::new();
    let probe = client
        .probe(3001, vec![started(), arrived(3002, 4, 5)])
        .await;
    client.commit(vec![StateUpdate::Location(LocationUpdate {
        x: 4,
        y: 6,
        map: None,
    })]);
    let result = client.confirm(&probe["probe_id"], 3002).await;
    assert_eq!(result["error"]["code"], "stale_probe", "{result}");
    assert_eq!(
        client.tool("get_map_exits", json!({"map_id":3001})).await["exits"],
        json!([])
    );
}

#[tokio::test]
async fn waiting_without_a_probe_id_observes_the_next_confirmation() {
    let mut client = Client::new();
    let probe = client
        .probe(3001, vec![started(), arrived(3002, 4, 5)])
        .await;
    let (result, saved) = tokio::join!(
        client.tool(
            "wait_for",
            json!({"condition":"map_exit_recorded","timeout_ms":800})
        ),
        async {
            observations::subscribed(&client.state, 1).await;
            client.confirm(&probe["probe_id"], 3002).await
        }
    );
    assert_eq!(saved["state"], "recorded", "{saved}");
    assert_eq!(result["probe_id"], probe["probe_id"], "{result}");
    assert_eq!(result["gateway"], probe["gateway"]);
}

fn at_door() -> StateUpdate {
    StateUpdate::Location(LocationUpdate {
        x: DOOR.x,
        y: DOOR.y,
        map: None,
    })
}

fn delayed_probe() -> Value {
    json!({"client":"42","action":"probe","map_id":3001,"x":12,"y":22,"delayed":true})
}

#[tokio::test]
async fn delayed_door_requires_the_exit_tile_then_review_and_keeps_its_mode_for_replay() {
    let mut client = Client::new();
    let app = client.app.clone();
    let (result, ()) = tokio::join!(call(&app, "record_map_exit", delayed_probe()), async {
        client.walk(step(3001)).await;
        client.commit(vec![planned(), started(), at_door()]);
        tokio::time::sleep(Duration::from_millis(5150)).await;
        client.commit(vec![arrived(3002, 4, 5)]);
    });
    let candidate = &result["structuredContent"];
    assert_eq!(candidate["state"], "pending_confirmation", "{result}");
    assert_eq!(candidate["gateway"]["delayed"], true);
    assert_eq!(
        client.tool("get_map_exits", json!({"map_id":3001})).await["exits"],
        json!([])
    );
    let saved = client.confirm(&candidate["probe_id"], 3002).await;
    assert_eq!(saved["state"], "recorded");
    client.commit(vec![arrived(3001, 11, 22)]);
    let trip = client.tool("travel_to", json!({"map_id":3002})).await;
    assert_eq!(trip["plan"]["gateways"][0]["delayed"], true);
    client.walk(step(3001)).await;
    client.commit(vec![started(), arrived(3002, 4, 5)]);
    let failed = client.outcome("travel_failed", &trip["travel_id"]).await;
    assert_eq!(failed["reason"], "unverified_exit", "{failed}");
}

#[tokio::test]
async fn delayed_probes_reject_departure_items_and_casting_after_reaching_the_tile() {
    for change in [
        StateUpdate::Location(LocationUpdate {
            x: HERE.x,
            y: HERE.y,
            map: None,
        }),
        StateUpdate::Action(ActionUpdate::ItemUsed { slot: 5 }),
        StateUpdate::Ability(AbilityUpdate::SpellBegin {
            slot: 3,
            total_lines: 1,
        }),
        started(),
    ] {
        let mut client = Client::new();
        let app = client.app.clone();
        let (result, ()) = tokio::join!(call(&app, "record_map_exit", delayed_probe()), async {
            client.walk(step(3001)).await;
            client.commit(vec![started(), at_door(), change, arrived(3002, 4, 5)]);
        });
        assert_eq!(
            result["structuredContent"]["error"]["code"], "travel_interrupted",
            "{result}"
        );
        assert_eq!(
            client.tool("get_map_exits", json!({"map_id":3001})).await["exits"],
            json!([])
        );
    }
}

#[tokio::test]
async fn preflight_snapshot_rebases_sequence_but_subsequent_gaps_interrupt_the_probe() {
    for gap in [false, true] {
        let mut client = Client::new();
        let app = client.app.clone();
        let (reply, ()) = tokio::join!(call(&app, "record_map_exit", delayed_probe()), async {
            let req = client.receive().await;
            assert_eq!(
                req.operation,
                ClientOperation::Snapshot(SnapshotFreshness::Fresh)
            );
            let mut fresh = client.snapshot();
            fresh.event_sequence += 5;
            fresh.revision += 5;
            commit_change(
                &client.state,
                &mut client.registry,
                observations::replacement(fresh.clone()),
            );
            req.reply
                .send(CommandReply::Snapshot(Box::new(fresh.clone())))
                .unwrap();
            client.accept_walk(step(3001)).await;
            if gap {
                fresh.event_sequence += 2;
                fresh.revision += 2;
                commit_change(
                    &client.state,
                    &mut client.registry,
                    observations::replacement(fresh),
                );
            }
            client.commit(vec![started(), at_door(), arrived(3002, 4, 5)]);
        });
        if gap {
            assert_eq!(
                reply["structuredContent"]["error"]["code"], "wait_interrupted",
                "{reply}"
            );
        } else {
            assert_eq!(
                reply["structuredContent"]["state"], "pending_confirmation",
                "{reply}"
            );
        }
    }
}

#[tokio::test]
async fn a_late_last_tile_after_an_early_stop_is_verified_without_resending_a_walk() {
    let mut client = Client::new();
    let trip = client
        .tool("travel_to", json!({"map_id":3001,"x":12,"y":22}))
        .await;
    client.walk(WalkTarget::Destination { x: 12, y: 22 }).await;
    client.commit(vec![
        started(),
        StateUpdate::Movement(MovementUpdate::Stopped {
            source: OURS,
            current: HERE,
            destination: Some(DOOR),
            reached_destination: Some(false),
            reason: MovementStopReason::Obstructed,
        }),
    ]);
    client.refresh().await;
    client.commit(vec![at_door()]);
    client.refresh().await;
    let result = client.outcome("travel_completed", &trip["travel_id"]).await;
    assert_eq!(
        result["position"],
        json!({"map_id":3001,"x":12,"y":22}),
        "{result}"
    );
    assert!(client.requests.try_recv().is_err());
}

impl Client {
    fn redraw(&mut self, map: u32, tile: ModelTilePosition, source: ActionSource) {
        let mut snap = self.snapshot();
        snap.event_sequence += 4;
        snap.revision += 4;
        snap.planned_route = Some(darpc_model::PlannedRoute {
            source,
            generation: 2,
            tiles: Vec::new(),
        });
        let ch = snap.character.as_mut().unwrap();
        ch.is_walking = false;
        ch.movement_source = None;
        let location = ch.location.as_mut().unwrap();
        location.id = map;
        location.x = Some(tile.x);
        location.y = Some(tile.y);
        commit_change(
            &self.state,
            &mut self.registry,
            observations::replacement(snap),
        );
    }
}

#[tokio::test]
async fn a_redraw_can_commit_the_final_tile_of_the_same_walk() {
    let mut client = Client::new();
    let trip = client
        .tool("travel_to", json!({"map_id":3001,"x":12,"y":22}))
        .await;
    client.walk(WalkTarget::Destination { x: 12, y: 22 }).await;
    client.commit(vec![planned(), started()]);
    client.redraw(3001, DOOR, OURS);
    client.refresh().await;
    let result = client.outcome("travel_completed", &trip["travel_id"]).await;
    assert_eq!(
        result["position"],
        json!({"map_id":3001,"x":12,"y":22}),
        "{result}"
    );
}

#[tokio::test]
async fn a_redraw_can_preserve_a_delayed_crossing_but_cannot_imply_the_exit_step() {
    for (saw_exit, source, expected) in [
        (false, OURS, "unexpected_map"),
        (true, ActionSource::Client, "wait_interrupted"),
        (true, OURS, "pending_confirmation"),
    ] {
        let mut client = Client::new();
        let app = client.app.clone();
        let (reply, ()) = tokio::join!(call(&app, "record_map_exit", delayed_probe()), async {
            client.walk(step(3001)).await;
            client.commit(vec![planned(), started()]);
            if saw_exit {
                client.redraw(3001, DOOR, OURS);
                client.redraw(3001, DOOR, OURS);
            }
            client.redraw(3002, ModelTilePosition { x: 4, y: 5 }, source);
        });
        let data = &reply["structuredContent"];
        let status = data["error"]["code"]
            .as_str()
            .or_else(|| data["state"].as_str());
        assert_eq!(status, Some(expected), "{reply}");
        assert_eq!(
            client.tool("get_map_exits", json!({"map_id":3001})).await["exits"],
            json!([])
        );
    }
}

#[tokio::test]
async fn immediate_redraw_requires_a_known_gate_its_command_and_the_exact_landing() {
    for (landing, verified, expected) in [
        (HERE, true, "travel_completed"),
        (DOOR, true, "unexpected_landing"),
        (HERE, false, "unexpected_map"),
    ] {
        let mut client = Client::new();
        if verified {
            client.learn(3001, 3002).await;
            client.commit(vec![arrived(3001, 11, 22)]);
            let trip = client.tool("travel_to", json!({"map_id":3002})).await;
            client.walk(step(3001)).await;
            client.commit(vec![planned(), started()]);
            client.redraw(3002, landing, OURS);
            let result = client
                .outcome(
                    if landing == HERE {
                        "travel_completed"
                    } else {
                        "travel_failed"
                    },
                    &trip["travel_id"],
                )
                .await;
            let status = result["reason"]
                .as_str()
                .or_else(|| result["condition"].as_str());
            assert_eq!(status, Some(expected), "{result}");
        } else {
            let app = client.app.clone();
            let (reply, ()) = tokio::join!(
                call(
                    &app,
                    "record_map_exit",
                    json!({"action":"probe","client":"42","map_id":3001,"x":12,"y":22})
                ),
                async {
                    client.walk(step(3001)).await;
                    client.commit(vec![planned(), started()]);
                    client.redraw(3002, landing, OURS);
                }
            );
            assert_eq!(
                reply["structuredContent"]["error"]["code"], expected,
                "{reply}"
            );
        }
        assert!(client.requests.try_recv().is_err());
    }
}

#[tokio::test]
async fn leaving_the_landing_while_the_map_settles_prevents_a_follow_up_walk() {
    let mut client = Client::new();
    client.learn(3001, 3002).await;
    client.commit(vec![arrived(3001, 11, 22)]);
    let trip = client
        .tool("travel_to", json!({"map_id":3002,"x":13,"y":22}))
        .await;
    client.walk(step(3001)).await;
    client.commit(vec![started(), arrived(3002, 11, 22)]);
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(client.requests.try_recv().is_err());
    client.commit(vec![at_door()]);
    let result = client
        .tool(
            "wait_for",
            json!({"condition":"travel_failed","travel_id":trip["travel_id"],"timeout_ms":1800}),
        )
        .await;
    assert_eq!(result["reason"], "travel_state_changed", "{result}");
    let prior = client
        .outcome("travel_leg_completed", &trip["travel_id"])
        .await;
    assert_eq!(prior["position"], json!({"map_id":3002,"x":11,"y":22}));
    assert_eq!(client.status().await["completed_legs"], 1);
    assert!(client.requests.try_recv().is_err());
}

#[tokio::test]
async fn arrival_waits_share_a_fresh_read_when_the_final_tile_event_is_missing() {
    let mut c = Client::new();
    let app = c.app.clone();
    let args = json!({"client":"42","condition":"arrived","x":12,"y":22,"timeout_ms":2500});
    let (first, second, ()) = tokio::join!(
        call(&app, "wait_for", args.clone()),
        call(&app, "wait_for", args),
        async {
            let request = c.receive().await;
            assert_eq!(
                request.operation,
                ClientOperation::Snapshot(SnapshotFreshness::Fresh)
            );
            let mut settled = c.snapshot();
            settled
                .character
                .as_mut()
                .unwrap()
                .location
                .as_mut()
                .unwrap()
                .x = Some(12);
            settled.revision += 1;
            request
                .reply
                .send(CommandReply::Snapshot(Box::new(settled.clone())))
                .unwrap();
            tokio::time::sleep(Duration::from_millis(25)).await;
            assert_eq!(c.state.observations.receiver_count(), 2);
            assert!(c.requests.try_recv().is_err());
            commit_change(
                &c.state,
                &mut c.registry,
                observations::replacement(settled),
            );
        },
    );
    for result in [first, second] {
        let data = &result["structuredContent"];
        assert_eq!(data["condition"], "arrived", "{data}");
        assert_eq!(data["map_id"], 3001);
        assert_eq!(data["x"], 12);
    }
}
mod patrol;
