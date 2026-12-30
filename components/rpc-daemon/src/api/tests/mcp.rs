use super::*;
use crate::{
    api::router_with_shutdown,
    commands::{ClientOperation, SnapshotFreshness},
    shutdown::Shutdown,
};
use axum::Router;
use serde_json::json;

mod abilities;
mod bulletin;
mod catalog;
mod combat;
mod dialogs;
mod exchange;
mod feedback;
mod group;
mod inventory;
mod merchant;
mod navigation;
mod nearby;
mod observations;
mod progression;
mod slots;
mod social;
mod transfers;
mod travel;

fn enabled(state: ApiState) -> Router {
    router_with_shutdown(state, Shutdown::new(), true)
}

fn request(body: impl Into<Body>) -> Request<Body> {
    Request::post("/mcp")
        .header(header::HOST, "127.0.0.1:2626")
        .header(header::ACCEPT, "application/json, text/event-stream")
        .header(header::CONTENT_TYPE, "application/json")
        .body(body.into())
        .unwrap()
}

async fn rpc(app: &Router, method: &str, params: Value) -> Value {
    let body = json!({"jsonrpc":"2.0","id":1,"method":method,"params":params});
    let response = app
        .clone()
        .oneshot(request(body.to_string()))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), 256 * 1024).await.unwrap();
    let reply: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(reply["id"], 1);
    reply
}

async fn call(app: &Router, name: &str, arguments: Value) -> Value {
    let reply = rpc(
        app,
        "tools/call",
        json!({"name":name,"arguments":arguments}),
    )
    .await;
    assert!(reply["result"].is_object(), "{reply}");
    reply["result"].clone()
}

fn accepted(kind: CommandKind) -> CommandReply {
    CommandReply::Result(CommandResult::Status(CommandStatus {
        command_id: 13,
        kind,
        state: CommandState::Accepted,
        enqueued_tick_ms: 10,
        deadline_tick_ms: 1010,
        started_tick_ms: None,
        completed_tick_ms: None,
        execution_us: None,
        main_thread_id: None,
        failure: None,
    }))
}

async fn rejected(snapshot: ModelClientSnapshot, name: &str, mut args: Value) {
    let (sender, receiver) = mpsc::sync_channel(1);
    let app = enabled(state_with_snapshot(snapshot).with_command_sender(sender));
    args["client"] = json!("42");
    if name == "wait_for" {
        args["timeout_ms"] = json!(30);
    }
    let reply = rpc(&app, "tools/call", json!({"name":name,"arguments":args})).await;
    assert!(
        reply["error"].is_object() || reply["result"]["isError"] == true,
        "{args}: {reply}"
    );
    assert_ne!(
        reply["result"]["structuredContent"]["error"]["code"], "wait_timeout",
        "{args}"
    );
    assert!(receiver.try_recv().is_err(), "{args}");
}

async fn routed(
    snapshot: ModelClientSnapshot,
    name: &str,
    args: Value,
    refresh: Option<SnapshotFreshness>,
    expected: Option<CommandKind>,
) -> Value {
    let refresh = refresh.map(|freshness| (freshness, snapshot.clone()));
    routed_with_snapshot(snapshot, name, args, refresh, expected).await
}

async fn routed_with_snapshot(
    snapshot: ModelClientSnapshot,
    name: &str,
    args: Value,
    refresh: Option<(SnapshotFreshness, ModelClientSnapshot)>,
    expected: Option<CommandKind>,
) -> Value {
    routed_with_state(state_with_snapshot(snapshot), name, args, refresh, expected).await
}

async fn routed_with_state(
    state: ApiState,
    name: &str,
    args: Value,
    refresh: Option<(SnapshotFreshness, ModelClientSnapshot)>,
    expected: Option<CommandKind>,
) -> Value {
    let (sender, receiver) = mpsc::sync_channel(1);
    let (events, _events) = mpsc::channel();
    let state = ApiState { events, ..state };
    let app = enabled(state.with_command_sender(sender));
    let worker = std::thread::spawn(move || {
        let receive = || {
            let call = receiver.recv_timeout(Duration::from_secs(3)).unwrap();
            assert_eq!(call.pid, 42);
            assert_eq!(call.identity, RegistryClientIdentity::from_hello(hello()));
            call
        };
        if let Some((freshness, snapshot)) = refresh {
            let call = receive();
            assert_eq!(call.operation, ClientOperation::Snapshot(freshness));
            call.reply
                .send(CommandReply::Snapshot(Box::new(snapshot)))
                .unwrap();
        }
        if let Some(kind) = expected {
            let call = receive();
            assert!(matches!(call.operation,
                ClientOperation::Command(CommandOperation::Submit { kind: actual, wait_ms, .. })
                if actual == kind && (!matches!(kind, CommandKind::CastSpell(_)) || wait_ms == 0)
            ));
            call.reply.send(accepted(kind)).unwrap();
        }
        receiver
    });
    let result = call(&app, name, args).await;
    assert!(worker.join().unwrap().try_recv().is_err());
    if expected.is_some() {
        assert_eq!(result["structuredContent"]["state"], "accepted", "{result}");
        assert_eq!(result["structuredContent"]["command_id"], 13);
    }
    result["structuredContent"].clone()
}

#[tokio::test]
async fn route_is_opt_in_and_rejects_browser_origins_bad_hosts_and_large_bodies() {
    let disabled = router(state()).oneshot(request("{}")).await.unwrap();
    assert_eq!(disabled.status(), StatusCode::NOT_FOUND);
    let app = enabled(state());
    for (header, value) in [
        (header::ORIGIN, "https://example.org"),
        (header::HOST, "example.org"),
    ] {
        let mut req = request("{}");
        req.headers_mut().insert(header, value.parse().unwrap());
        let response = app.clone().oneshot(req).await.unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }
    let oversized = app.oneshot(request(" ".repeat(65537))).await.unwrap();
    assert_eq!(oversized.status(), StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn negotiates_mcp_and_advertises_typed_tools() {
    let app = enabled(empty_state());
    let reply = rpc(
        &app,
        "initialize",
        json!({
            "protocolVersion":"2025-11-25", "capabilities":{},
            "clientInfo":{"name":"test","version":"1"}
        }),
    )
    .await;
    assert!(
        reply["result"]["capabilities"]["tools"].is_object(),
        "{reply}"
    );
    let list = rpc(&app, "tools/list", json!({})).await;
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 123);
    for old in [
        "interact",
        "dismiss_dialog",
        "select_field_map",
        "look_at",
        "get_eligible_items",
        "capture_frame",
        "respond_dialog",
        "respond_group_invite",
        "respond_exchange",
    ] {
        assert!(tools.iter().all(|t| t["name"] != old), "{old}");
    }
    let find = |name: &str| tools.iter().find(|t| t["name"] == name).unwrap();
    for name in [
        "get_shop_items",
        "get_bank_items",
        "get_bank_prompt",
        "plan_travel",
        "get_map_exits",
        "get_reachable_maps",
        "get_tile_info",
        "plan_walk",
        "check_walk_route",
        "get_map_area",
        "find_nearest_walkable_tile",
        "find_nearest_object",
        "get_routes",
        "get_patrol_status",
        "plan_patrol",
        "get_follow_status",
        "plan_walk_to_object",
        "get_waypoints",
        "get_travel_status",
        "get_eligible_inventory_items",
        "get_repair_quote",
        "get_sell_quote",
        "get_slot_layout",
        "get_snapshot",
        "get_object",
        "find_ground_items",
        "get_inventory_capacity",
        "check_pickup",
        "get_facing_object",
        "check_attack_position",
        "get_progression",
        "get_ability_progress",
        "get_session_stats",
        "get_ready_abilities",
        "find_targets",
        "check_spell_target",
        "get_cast_status",
        "get_group_health",
        "get_combat_events",
        "find_lowest_health_object",
        "get_nearby_objects",
        "wait_for",
        "get_message_dialogs",
        "get_messages",
        "get_group",
        "get_exchange",
        "get_online_players",
        "inspect_player",
        "get_legend",
        "get_bulletin",
    ] {
        assert_eq!(find(name)["annotations"]["readOnlyHint"], true);
    }
    for name in [
        "record_route",
        "save_route",
        "delete_route",
        "collect_ground_item",
        "assail",
        "move_to_attack_position",
        "start_session",
        "start_patrol",
        "pause_patrol",
        "follow_object",
        "talk_to_npc",
        "respond_to_dialog",
        "dismiss_message_dialog",
        "swap_items",
        "swap_skills",
        "swap_spells",
        "use_item",
        "unequip",
        "pickup_item",
        "use_skill",
        "cast_spell",
        "look_at_tile",
        "walk_step",
        "face_object",
        "walk_to_object",
        "select_field_map_destination",
        "set_group_open",
        "invite_to_group",
        "respond_to_group_invite",
        "leave_group",
        "start_exchange",
        "add_to_exchange",
        "respond_to_exchange",
        "send_message",
        "emote",
        "open_bulletin",
        "navigate_bulletin",
        "close_bulletin",
    ] {
        assert_eq!(find(name)["annotations"]["readOnlyHint"], false);
    }
    assert_eq!(
        find("get_slot_layout")["inputSchema"]["properties"]["panel"]["default"],
        "inventory"
    );
    for (tool, capacity) in [("swap_items", 59), ("swap_skills", 90), ("swap_spells", 90)] {
        let swap = find(tool);
        assert_eq!(swap["annotations"]["idempotentHint"], false);
        let schema = &swap["inputSchema"];
        assert_eq!(schema["additionalProperties"], false);
        for endpoint in ["source", "destination"] {
            let field = &schema["properties"][endpoint];
            let selector = match field["$ref"].as_str() {
                Some(path) => schema.pointer(path.strip_prefix('#').unwrap()).unwrap(),
                None => field,
            };
            let choices = selector["anyOf"]
                .as_array()
                .unwrap_or_else(|| panic!("{schema}"));
            assert!(
                choices
                    .iter()
                    .any(|choice| choice["properties"]["slot"]["maximum"] == capacity),
                "{schema}"
            );
            assert!(
                choices
                    .iter()
                    .any(|choice| choice["properties"]["name"]["type"] == "string")
            );
        }
    }
    for name in ["drop_item", "drop_gold", "give_item", "give_gold"] {
        let tool = find(name);
        assert_eq!(tool["annotations"]["readOnlyHint"], false);
        assert_eq!(tool["annotations"]["destructiveHint"], true);
        assert_eq!(tool["annotations"]["idempotentHint"], false);
        let args = &tool["inputSchema"]["properties"];
        if name.starts_with("drop") {
            assert_eq!(args["x"]["minimum"], 0);
            assert_eq!(args["y"]["minimum"], 0);
        } else {
            assert!(args["target"]["anyOf"].is_array());
        }
        if name.ends_with("item") {
            assert_eq!(args["quantity"]["default"], 1);
        } else {
            assert_eq!(args["amount"]["minimum"], 1);
        }
    }
    for name in ["deposit_item", "withdraw_item", "sell_item", "repair_item"] {
        let tool = find(name);
        assert_eq!(tool["annotations"]["readOnlyHint"], false);
        assert_eq!(tool["annotations"]["destructiveHint"], true);
        assert_eq!(tool["annotations"]["idempotentHint"], false);
        let schema = &tool["inputSchema"];
        assert_eq!(schema["additionalProperties"], false);
        assert_eq!(schema["properties"]["name"]["minLength"], 1);
        if name == "repair_item" {
            assert_eq!(schema["if"]["properties"]["all"]["const"], true);
            assert_eq!(schema["then"]["not"]["required"], json!(["name"]));
            assert_eq!(schema["else"]["required"], json!(["name"]));
            assert!(schema["properties"]["name"].get("default").is_none());
        } else {
            assert_eq!(schema["required"], json!(["client", "name"]));
        }
        if matches!(name, "sell_item" | "repair_item") {
            assert_eq!(schema["properties"]["all"]["default"], false);
        } else {
            assert!(schema["properties"].get("all").is_none());
        }
    }
    for name in [
        "open_merchant_service",
        "request_item_quote",
        "respond_to_quote",
    ] {
        let tool = find(name);
        assert_eq!(tool["annotations"]["readOnlyHint"], false);
        assert_eq!(
            tool["annotations"]["destructiveHint"],
            name == "respond_to_quote"
        );
        assert_eq!(tool["annotations"]["idempotentHint"], false);
        assert_eq!(tool["inputSchema"]["properties"]["revision"]["minimum"], 1);
    }
    let service = &find("open_merchant_service")["inputSchema"]["properties"]["service"];
    assert_eq!(service["enum"].as_array().unwrap().len(), 7);
    let answer = &find("respond_to_quote")["inputSchema"]["properties"];
    assert_eq!(answer["action"]["enum"], json!(["accept", "decline"]));
    assert!(answer["max_price"].is_object() && answer["min_price"].is_object());
    for name in ["deposit_gold", "withdraw_gold"] {
        let tool = find(name);
        assert_eq!(tool["annotations"]["readOnlyHint"], false);
        assert_eq!(tool["annotations"]["destructiveHint"], true);
        assert_eq!(tool["annotations"]["idempotentHint"], false);
        let schema = &tool["inputSchema"];
        assert_eq!(schema["additionalProperties"], false);
        assert_eq!(schema["required"], json!(["client", "revision", "amount"]));
        assert_eq!(schema["properties"]["revision"]["minimum"], 1);
        assert_eq!(schema["properties"]["amount"]["minimum"], 1);
        assert!(schema["properties"]["npc"].is_object());
    }
    let picker = &find("get_eligible_inventory_items")["inputSchema"]["properties"];
    assert_eq!(picker["slot"]["maximum"], 59);
    assert_eq!(picker["name"]["minLength"], 1);
    let buy = find("buy_item");
    assert_eq!(buy["annotations"]["readOnlyHint"], false);
    assert_eq!(buy["annotations"]["destructiveHint"], true);
    assert_eq!(buy["annotations"]["idempotentHint"], false);
    let schema = &buy["inputSchema"];
    assert_eq!(schema["required"], json!(["client", "revision", "name"]));
    assert_eq!(schema["properties"]["quantity"]["default"], 1);
    assert!(schema["properties"]["max_price"].is_object());
    for name in ["get_shop_items", "get_bank_items"] {
        let page = &find(name)["inputSchema"]["properties"];
        assert_eq!(page["count"]["default"], 20);
        assert_eq!(page["count"]["maximum"], 100);
    }
    let respond = &find("respond_to_dialog")["inputSchema"];
    assert_eq!(respond["oneOf"].as_array().unwrap().len(), 5);
    let select = respond["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["properties"]["action"]["const"] == "select")
        .unwrap();
    assert_eq!(select["properties"]["quantity"]["default"], 1);
    assert_eq!(respond["unevaluatedProperties"], false);
    assert_eq!(respond["properties"]["revision"]["minimum"], 1);
    assert_eq!(
        find("dismiss_message_dialog")["inputSchema"]["additionalProperties"],
        false
    );
    let nearby = &find("get_nearby_objects")["inputSchema"];
    assert_eq!(nearby["required"], json!(["client"]));
    assert_eq!(nearby["properties"]["detail"]["default"], "compact");
    assert_eq!(
        nearby["properties"]["detail"]["enum"],
        json!(["compact", "full"])
    );
    assert_eq!(nearby["properties"]["include_self"]["default"], false);
    assert_eq!(nearby["properties"]["types"]["minItems"], 1);
    assert_eq!(nearby["properties"]["types"]["maxItems"], 4);
    assert_eq!(nearby["additionalProperties"], false);
    assert_eq!(
        find("delete_waypoint")["annotations"]["destructiveHint"],
        true
    );
    assert_eq!(find("save_waypoint")["annotations"]["idempotentHint"], true);
    for tool in ["plan_travel", "travel_to"] {
        let schema = &find(tool)["inputSchema"];
        assert_eq!(schema["required"], json!(["client"]));
        assert_eq!(schema["oneOf"].as_array().unwrap().len(), 2);
        assert!(schema["properties"]["waypoint"].is_object());
    }
    assert_eq!(
        find("delete_map_exit")["annotations"]["destructiveHint"],
        true
    );
    let gateway = &find("delete_map_exit")["inputSchema"]["properties"]["gateway"];
    assert_eq!(gateway["required"], json!(["approach", "exit", "arrival"]));
    let route = &find("walk_route")["inputSchema"]["properties"]["tiles"];
    assert_eq!(route["minItems"], 1);
    assert_eq!(route["maxItems"], 256);
    for tool in [
        "record_map_exit",
        "travel_to",
        "walk_route",
        "delete_map_exit",
    ] {
        assert_eq!(find(tool)["annotations"]["readOnlyHint"], false);
        assert_eq!(find(tool)["annotations"]["idempotentHint"], false);
    }
    assert_eq!(
        find("record_map_exit")["inputSchema"]["oneOf"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        find("travel_to")["inputSchema"]["dependentRequired"]["x"],
        json!(["y"])
    );
    let wait = &find("wait_for")["inputSchema"];
    assert_eq!(wait["oneOf"].as_array().unwrap().len(), 144);
    for old in [
        "emoted",
        "pickup_failed",
        "player_visible",
        "player_inspected",
    ] {
        assert!(
            wait["oneOf"]
                .as_array()
                .unwrap()
                .iter()
                .all(|schema| schema["properties"]["condition"]["const"] != old),
            "{old}"
        );
    }
    let condition = |name: &str| {
        wait["oneOf"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["properties"]["condition"]["const"] == name)
            .unwrap()
    };
    for name in [
        "follow_started",
        "follow_stopped",
        "follow_blocked",
        "follow_target_lost",
    ] {
        assert_eq!(condition(name)["properties"]["follow_id"]["minimum"], 1);
    }
    for name in [
        "pickup_submitted",
        "inventory_space_available",
        "inventory_full",
        "weight_above",
        "weight_below",
        "weight_full",
        "ground_item_in_range",
        "ground_item_out_of_range",
        "facing_direction",
        "facing_object",
        "target_adjacent",
        "target_attackable",
        "attack_submitted",
        "target_health_decreased",
        "target_health_increased",
        "experience_gained",
        "experience_at_least",
        "ability_points_gained",
        "ability_points_at_least",
        "level_up",
        "ability_level_up",
        "skill_level_up",
        "spell_level_up",
        "ability_ready",
        "target_available",
        "cast_started",
        "cast_interrupted",
        "cast_idle",
    ] {
        assert!(condition(name).is_object());
    }
    for name in [
        "object_moved",
        "object_out_of_range",
        "target_in_range",
        "target_out_of_range",
    ] {
        assert_eq!(condition(name)["properties"]["object_id"]["minimum"], 1);
    }
    for schema in [
        &find("check_walk_route")["inputSchema"],
        condition("route_clear"),
        condition("route_blocked"),
    ] {
        assert_eq!(schema["properties"]["tiles"]["maxItems"], 256, "{schema}");
        assert_eq!(schema["properties"]["allow_exits"]["default"], false);
    }
    for name in ["tile_walkable", "tile_blocked"] {
        assert_eq!(condition(name)["properties"]["x"]["minimum"], 0);
    }
    for input in [
        &find("use_skill")["inputSchema"],
        &find("cast_spell")["inputSchema"],
        condition("skill_ready"),
        condition("spell_ready"),
    ] {
        assert_eq!(input["not"]["required"], json!(["slot", "name"]), "{input}");
        assert_eq!(input["anyOf"][0]["properties"]["slot"]["maximum"], 90);
    }
    for input in [
        &find("walk_to_object")["inputSchema"],
        condition("object_in_range"),
    ] {
        assert_eq!(input["properties"]["distance"]["default"], 1);
        assert_eq!(input["properties"]["distance"]["maximum"], 255);
        assert_eq!(input["properties"]["object_id"]["minimum"], 1);
    }
    assert_eq!(
        find("select_field_map_destination")["inputSchema"]["properties"]["revision"]["minimum"],
        1
    );
    assert_eq!(wait["if"]["properties"]["panel"]["const"], "inventory");
    assert_eq!(wait["then"]["properties"]["slot"]["maximum"], 59);
    for name in ["slot_changed", "slot_empty", "slot_contains"] {
        let fields = &condition(name)["properties"];
        assert_eq!(fields["slot"]["minimum"], 1);
        assert_eq!(
            fields["panel"]["enum"],
            json!(["inventory", "skills", "spells"])
        );
        assert_eq!(fields["name"].is_object(), name == "slot_contains");
    }
    for name in ["map_entered", "field_destination_available"] {
        assert!(condition(name)["properties"]["name"].is_object());
        assert!(condition(name)["properties"]["map_id"].is_object());
    }
    let waypoint = &condition("waypoint_reached")["properties"];
    assert!(waypoint["waypoint"].is_object());
    assert!(waypoint.get("position").is_none());
    for name in [
        "travel_completed",
        "travel_failed",
        "travel_cancelled",
        "travel_leg_completed",
        "travel_waiting_at_exit",
    ] {
        assert!(condition(name)["properties"]["travel_id"].is_object());
    }
    assert!(condition("map_exit_recorded")["properties"]["probe_id"].is_object());
    assert!(condition("walking_obstructed")["properties"]["command_id"].is_object());
    for name in [
        "walking_stopped",
        "walking_started",
        "walking_route_changed",
    ] {
        assert_eq!(condition(name)["properties"]["command_id"]["minimum"], 1);
    }
    for name in ["tile_occupied", "tile_unoccupied"] {
        for axis in ["x", "y"] {
            assert_eq!(condition(name)["properties"][axis]["minimum"], 0);
        }
    }
    assert!(condition("object_disappeared")["properties"]["object_id"].is_object());
    for name in [
        "ground_item_appeared",
        "ground_item_disappeared",
        "pickup_carry_limit_reached",
    ] {
        let filter = condition(name);
        assert_eq!(filter["dependentRequired"], json!({"x":["y"], "y":["x"]}));
        if name != "pickup_carry_limit_reached" {
            for key in ["object_id", "sprite", "dye_color"] {
                assert!(filter["properties"][key].is_object());
            }
        }
    }
    assert!(condition("field_map_opened").is_object());
    let open = &find("open_bulletin")["inputSchema"];
    assert_eq!(open["dependentRequired"], json!({"x":["y"],"y":["x"]}));
    assert_eq!(open["required"], json!(["client"]));
    let get = &find("get_bulletin")["inputSchema"]["properties"];
    assert_eq!(get["detail"]["default"], "compact");
    assert_eq!(get["detail"]["enum"], json!(["compact", "full"]));
    let navigate = &find("navigate_bulletin")["inputSchema"];
    assert_eq!(navigate["unevaluatedProperties"], false);
    assert_eq!(navigate["properties"]["revision"]["minimum"], 1);
    assert_eq!(
        find("close_bulletin")["inputSchema"]["properties"]["revision"]["minimum"],
        1
    );
    let actions = navigate["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .map(|action| &action["properties"]["action"]["const"])
        .collect::<Vec<_>>();
    assert_eq!(
        actions,
        [
            "open_section",
            "select_section",
            "open_entry",
            "select_entry",
            "load_older",
            "scroll",
            "back",
            "forward",
            "previous_entry",
            "next_entry"
        ]
    );
    assert!(condition("bulletin_opened").is_object());
    assert!(condition("bulletin_closed").is_object());
    let changed = &condition("bulletin_changed")["properties"];
    for key in ["revision", "view", "section_id", "entry_id"] {
        assert!(changed[key].is_object());
    }
    let invite = &find("invite_to_group")["inputSchema"]["properties"]["target"];
    assert_eq!(invite["anyOf"][0]["maxLength"], 28);
    assert_eq!(invite["anyOf"][1]["minimum"], 1);
    let answer = &find("respond_to_group_invite")["inputSchema"]["properties"];
    assert_eq!(answer["invitation_id"]["minimum"], 1);
    assert_eq!(answer["action"]["enum"], json!(["accept", "decline"]));
    let leave = find("leave_group");
    assert_eq!(leave["annotations"]["destructiveHint"], true);
    assert_eq!(
        leave["inputSchema"]["properties"]["confirm_disband"]["default"],
        false
    );
    for (name, field) in [
        ("group_invitation_received", "inviter"),
        ("group_member_joined", "name"),
        ("group_member_left", "name"),
    ] {
        assert_eq!(condition(name)["properties"][field]["maxLength"], 64);
    }
    assert!(condition("group_disbanded").is_object());
    for name in [
        "exchange_opened",
        "exchange_offer_changed",
        "exchange_accepted",
        "exchange_completed",
        "exchange_cancelled",
    ] {
        let fields = &condition(name)["properties"];
        assert!(fields["exchange_id"].is_object(), "{fields}");
        assert_eq!(fields["partner"]["maxLength"], 255);
        assert_eq!(
            fields.get("party").is_some(),
            matches!(name, "exchange_offer_changed" | "exchange_accepted")
        );
    }
    for name in ["start_exchange", "add_to_exchange", "respond_to_exchange"] {
        assert_eq!(find(name)["annotations"]["destructiveHint"], true);
    }
    let offer = &find("start_exchange")["inputSchema"]["properties"]["offer"]["anyOf"];
    assert_eq!(offer[0]["properties"]["quantity"]["default"], 1, "{offer}");
    assert_eq!(offer[0]["properties"]["quantity"]["maximum"], 255);
    assert_eq!(offer[1]["properties"]["gold"]["minimum"], 1);
    let answers = &find("respond_to_exchange")["inputSchema"]["oneOf"];
    let reviewed = &answers[0]["properties"]["expected"];
    assert_eq!(
        reviewed["properties"]["local"]["properties"]["items"]["maxItems"], 8,
        "{answers}"
    );
    assert_eq!(reviewed["additionalProperties"], false);
    assert_eq!(answers[1]["properties"]["action"]["const"], "cancel");
    for schema in [
        &find("set_group_open")["inputSchema"],
        condition("group_open"),
    ] {
        assert_eq!(schema["properties"]["open"]["type"], "boolean");
        assert!(
            schema["required"]
                .as_array()
                .unwrap()
                .contains(&json!("open"))
        );
    }
    assert_eq!(
        find("set_group_open")["annotations"]["idempotentHint"],
        true
    );
    let cast = &find("cast_spell")["inputSchema"];
    assert_eq!(
        cast["allOf"][0]["not"]["required"],
        json!(["target", "input"])
    );
    assert_eq!(cast["properties"]["input"]["maxLength"], 100);
    let messages = &find("get_messages")["inputSchema"]["properties"];
    assert_eq!(messages["channels"]["default"], json!(["system"]));
    assert_eq!(
        messages["channels"]["items"]["enum"]
            .as_array()
            .unwrap()
            .len(),
        7
    );
    assert_eq!(messages["count"]["maximum"], 100);
    assert_eq!(
        condition("message_received")["properties"]["channel"]["default"],
        "system"
    );
    assert_eq!(
        condition("message_received")["properties"]["sender"]["maxLength"],
        15
    );
    let online = &find("get_online_players")["inputSchema"];
    let message = condition("message_received");
    assert_eq!(message["not"]["required"], json!(["channel", "channels"]));
    assert_eq!(message["properties"]["channels"]["minItems"], 1);
    assert_eq!(message["properties"]["channels"]["maxItems"], 7);
    assert_eq!(
        message["properties"]["channels"]["items"],
        messages["channels"]["items"]
    );
    assert_eq!(
        find("emote")["inputSchema"]["oneOf"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        condition("emote_requested")["not"]["required"],
        json!(["code", "name"])
    );
    for name in ["player_online", "player_offline", "player_status_changed"] {
        let query = condition(name);
        assert_eq!(query["properties"]["name"]["maxLength"], 24);
        assert!(
            query["required"]
                .as_array()
                .unwrap()
                .contains(&json!("name"))
        );
        assert_eq!(
            query["properties"]["state"].is_object(),
            name != "player_offline"
        );
    }
    assert_eq!(
        online["properties"]["guild_only"]["default"], false,
        "{online}"
    );
    assert_eq!(online["properties"]["classes"]["minItems"], 1);
    assert_eq!(online["properties"]["states"]["minItems"], 1);
    assert_eq!(online["required"], json!(["client"]));
    assert_eq!(online["additionalProperties"], false);
    let send = &find("send_message");
    assert_eq!(send["annotations"]["idempotentHint"], false);
    assert_eq!(send["annotations"]["destructiveHint"], true);
    let input = &send["inputSchema"];
    assert_eq!(input["additionalProperties"], false, "{input}");
    assert_eq!(input["properties"]["content"]["maxLength"], 100);
    assert_eq!(input["properties"]["recipient"]["maxLength"], 15);
    assert_eq!(input["if"]["properties"]["channel"]["const"], "whisper");
    assert_eq!(input["then"]["required"], json!(["recipient"]));
    for name in ["player_in_view", "player_profile_available"] {
        let query = condition(name);
        assert_eq!(query["properties"]["include_hidden"]["default"], true);
        assert!(
            query["required"]
                .as_array()
                .unwrap()
                .contains(&json!("name"))
        );
    }
    for name in [
        "legend_mark_added",
        "legend_mark_changed",
        "legend_mark_removed",
    ] {
        assert_eq!(condition(name)["properties"]["tag"]["maxLength"], 255);
    }
    assert_eq!(
        find("look_at_tile")["inputSchema"]["dependentRequired"]["x"],
        json!(["y"])
    );
    for name in ["durability_increased", "durability_full"] {
        let target = condition(name);
        assert_eq!(target["oneOf"].as_array().unwrap().len(), 3);
        assert_eq!(target["anyOf"][0]["properties"]["slot"]["maximum"], 59);
        assert_eq!(
            target["anyOf"][1]["properties"]["equipment_slot"]["enum"]
                .as_array()
                .unwrap()
                .len(),
            18
        );
        assert_eq!(target["anyOf"][2]["properties"]["name"]["minLength"], 1);
    }
    for name in ["gold_increased", "gold_decreased"] {
        assert!(condition(name)["properties"]["from"].is_object());
    }
    for name in ["gold_at_least", "gold_at_most"] {
        assert_eq!(condition(name)["properties"]["threshold"]["minimum"], 0);
    }
    let delta = &condition("gold_delta")["properties"];
    assert_eq!(delta["from"]["minimum"], 0);
    assert_eq!(delta["delta"]["minimum"], -4294967295_i64);
    assert_eq!(delta["delta"]["maximum"], 4294967295_i64);
    assert_eq!(delta["delta"]["not"]["const"], 0);
    assert!(condition("dialog_closed").is_object());
    let ready = &condition("dialog_ready")["properties"];
    assert!(ready["npc"].is_object());
    assert!(ready["interaction"].is_object());
    for name in [
        "merchant_service_ready",
        "sell_quote_ready",
        "repair_quote_ready",
        "shop_item_available",
        "bank_item_available",
        "merchant_item_eligible",
    ] {
        assert!(condition(name)["properties"]["npc"].is_object());
    }
    assert!(condition("merchant_service_ready")["properties"]["service"].is_object());
    assert!(condition("shop_item_available")["properties"]["max_price"].is_object());
    assert_eq!(
        condition("bank_item_available")["properties"]["min_quantity"]["minimum"],
        1
    );
    assert_eq!(
        condition("merchant_item_eligible")["properties"]["service"]["enum"],
        json!(["sell", "fix_item", "deposit_item", null])
    );
    let quantity = condition("item_quantity");
    assert_eq!(quantity["properties"]["quantity"]["minimum"], 0);
    for input in [
        &find("use_item")["inputSchema"],
        &find("request_item_quote")["inputSchema"],
        quantity,
        condition("merchant_item_eligible"),
        condition("item_quantity_increased"),
        condition("item_quantity_decreased"),
    ] {
        assert_eq!(input["not"]["required"], json!(["slot", "name"]), "{input}");
        assert_eq!(input["anyOf"][0]["properties"]["slot"]["minimum"], 1);
        assert_eq!(input["anyOf"][0]["properties"]["slot"]["maximum"], 59);
        assert_eq!(input["anyOf"][1]["properties"]["name"]["minLength"], 1);
    }
    let slots = &find("unequip")["inputSchema"]["properties"]["slot"]["enum"];
    assert_eq!(slots.as_array().unwrap().len(), 18);
    assert!(slots.as_array().unwrap().contains(&json!("left_ring")));
    assert_eq!(
        find("pickup_item")["inputSchema"]["properties"]["x"]["minimum"],
        0
    );
    assert_eq!(wait["properties"]["timeout_ms"]["maximum"], 60_000);
    assert_eq!(wait["properties"]["timeout_ms"]["default"], 10_000);
    assert_eq!(find("take_screenshot")["annotations"]["readOnlyHint"], true);
    assert_eq!(
        find("take_screenshot")["inputSchema"]["required"],
        json!(["client"])
    );
    let cursor = &find("take_screenshot")["inputSchema"]["properties"]["include_cursor"];
    assert_eq!(cursor["type"], "boolean");
    assert_eq!(cursor["default"], true);
    assert_eq!(find("get_character")["annotations"]["readOnlyHint"], true);
    assert_eq!(find("walk_to")["annotations"]["readOnlyHint"], false);
    assert_eq!(
        find("walk_to")["inputSchema"]["properties"]["x"]["type"],
        "integer"
    );
    assert_eq!(
        call(&app, "list_clients", json!({})).await["structuredContent"]["clients"],
        json!([])
    );
}

#[tokio::test]
async fn capture_only_accepts_tracked_client_selectors() {
    let app = enabled(empty_state());
    let result = call(&app, "take_screenshot", json!({"client":"42"})).await;
    assert_eq!(result["isError"], true);
    assert_eq!(
        result["structuredContent"]["error"]["code"],
        "client_not_found"
    );
    let reply = rpc(
        &app,
        "tools/call",
        json!({
            "name": "take_screenshot", "arguments": {"client":"42", "hwnd":1}
        }),
    )
    .await;
    assert!(reply["error"].is_object() || reply["result"]["isError"] == true);
}

#[tokio::test]
async fn cursor_free_requires_a_connection_and_does_not_fall_back_to_window_capture() {
    let (state, _receiver) = state_with_status(ConnectionEvent::NotLoaded { pid: 42 });
    let app = enabled(state);
    let result = call(
        &app,
        "take_screenshot",
        json!({"client":"42", "include_cursor":false}),
    )
    .await;
    assert_eq!(result["isError"], true);
    assert_eq!(
        result["structuredContent"]["error"]["code"],
        "capture_requires_dll"
    );
    let reply = rpc(
        &app,
        "tools/call",
        json!({
            "name": "take_screenshot", "arguments": {"client":"42", "include_cursor":"false"}
        }),
    )
    .await;
    assert!(reply["error"].is_object() || reply["result"]["isError"] == true);
}

#[cfg(windows)]
#[tokio::test]
async fn cursor_free_scene_pipe_to_mcp_png() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use darpc_protocol::scene::{self, Format, Scene};
    use darpc_win32::pipe::{PipeClient, PipeServer, StopEvent, scene::Server};
    let pid = std::process::id();
    let hello = Hello {
        process_id: pid,
        ..hello()
    };
    let (state, _receiver) = state_with_status(ConnectionEvent::Connected {
        pid,
        hello,
        selected_version: SUPPORTED_VERSIONS.max,
    });
    let app = enabled(state);
    let control = PipeServer::bind(pid, StopEvent::new().unwrap()).unwrap();
    let _peer = PipeClient::connect(pid).unwrap();
    control.accept().unwrap();
    let _server = Server::start(&control, hello.dll_instance_id, || {
        let mut pixels = scene::buffer();
        pixels[..2].copy_from_slice(&0xf800u16.to_le_bytes());
        Some(Scene {
            format: Format::Rgb565,
            pixels,
        })
    })
    .unwrap();
    let result = call(
        &app,
        "take_screenshot",
        json!({"client":pid.to_string(), "include_cursor":false}),
    )
    .await;
    assert_eq!(result["structuredContent"]["pid"], pid);
    let bytes = STANDARD
        .decode(result["content"][0]["data"].as_str().unwrap())
        .unwrap();
    let mut decoder = png::Decoder::new(io::Cursor::new(bytes))
        .read_info()
        .unwrap();
    let mut rgb = vec![0; scene::WIDTH * scene::HEIGHT * 3];
    let info = decoder.next_frame(&mut rgb).unwrap();
    assert_eq!((info.width, info.height), (640, 480));
    assert_eq!(rgb[..6], [255, 0, 0, 255, 255, 255]);
}

#[tokio::test]
async fn observations_match_rest_and_refuse_stale_data() {
    let (state, mut registry) = state_and_registry();
    let app = enabled(state.clone());
    for (tool, path) in [
        ("get_character", "status"),
        ("get_inventory", "items"),
        ("get_skills", "skills"),
        ("get_spells", "spells"),
        ("get_active_effects", "effects"),
        ("get_dialog", "dialog"),
    ] {
        let rest = app
            .clone()
            .oneshot(
                Request::get(format!("/clients/42/{path}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let bytes = to_bytes(rest.into_body(), 256 * 1024).await.unwrap();
        let expected: Value = serde_json::from_slice(&bytes).unwrap();
        let result = call(&app, tool, json!({"client":"SiLo"})).await;
        assert_eq!(result["structuredContent"], expected, "{tool}");
    }
    commit_change(
        &state,
        &mut registry,
        ConnectionEvent::SnapshotUnavailable {
            pid: 42,
            identity: RegistryClientIdentity::from_hello(hello()),
            reason: "gap".into(),
        },
    );
    for (tool, code) in [
        ("get_character", "observation_unavailable"),
        ("stop_walking", "client_state_unavailable"),
    ] {
        let result = call(&app, tool, json!({"client":"42"})).await;
        assert_eq!(result["isError"], true);
        assert_eq!(result["structuredContent"]["error"]["code"], code);
    }
}

#[tokio::test]
async fn lifecycle_uses_the_tracked_client_and_existing_loader() {
    let (state, receiver) = state_with_status(ConnectionEvent::NotLoaded { pid: 42 });
    let app = enabled(state);
    let missing = call(&app, "attach_client", json!({"client":"99"})).await;
    assert_eq!(
        missing["structuredContent"]["error"]["code"],
        "client_not_found"
    );
    assert!(receiver.try_recv().is_err());
    let result = call(&app, "attach_client", json!({"client":"42"})).await;
    assert_eq!(result["structuredContent"]["was_loaded"], true);
    assert!(matches!(
        receiver.try_recv().unwrap(),
        DaemonEvent::Status(ConnectionEvent::Initializing { pid: 42 })
    ));
    assert!(matches!(
        receiver.try_recv().unwrap(),
        DaemonEvent::Status(ConnectionEvent::Connecting { pid: 42 })
    ));
    let (state, _receiver) = state_with_status(ConnectionEvent::Connected {
        pid: 42,
        hello: hello(),
        selected_version: SUPPORTED_VERSIONS.max,
    });
    let result = call(&enabled(state), "detach_client", json!({"client":"42"})).await;
    assert_eq!(result["structuredContent"]["was_unloaded"], true);
}

#[tokio::test]
async fn rejects_invalid_movement_before_dispatch_and_reports_disconnected_queues() {
    let (sender, receiver) = mpsc::sync_channel(1);
    let app = enabled(state().with_command_sender(sender));
    let invalid = call(&app, "walk_to", json!({"client":"42","x":-1,"y":0})).await;
    assert_eq!(
        invalid["structuredContent"]["error"]["code"],
        "invalid_destination"
    );
    let malformed = rpc(
        &app,
        "tools/call",
        json!({"name":"turn","arguments":{"client":"42","direction":"east","extra":1}}),
    )
    .await;
    assert!(malformed["error"].is_object() || malformed["result"]["isError"] == true);
    assert!(receiver.try_recv().is_err());
    drop(receiver);
    let result = call(&app, "turn", json!({"client":"42","direction":"west"})).await;
    assert_eq!(result["isError"], true);
}

#[tokio::test]
async fn routes_one_walk_and_reports_pending_then_failed_status_without_retrying() {
    let (sender, receiver) = mpsc::sync_channel(1);
    let (events, _event_receiver) = mpsc::channel();
    let (_, registry) = state_and_registry();
    let state = ApiState::new(registry.snapshot(), Arc::new(FakeLifecycle), events);
    let app = enabled(state.with_command_sender(sender));
    let worker = std::thread::spawn(move || {
        let kind = CommandKind::Walk(WalkTarget::Destination { x: 1, y: 2 });
        for pending in [true, false] {
            let call = receiver.recv_timeout(Duration::from_secs(2)).unwrap();
            assert_eq!(call.pid, 42);
            assert_eq!(call.identity, RegistryClientIdentity::from_hello(hello()));
            if pending {
                assert!(
                    matches!(call.operation, ClientOperation::Command(CommandOperation::Submit{kind:k,..}) if k==kind)
                );
            } else {
                assert!(matches!(
                    call.operation,
                    ClientOperation::Command(CommandOperation::Query {
                        command_id: 7,
                        wait_ms: 0
                    })
                ));
            }
            call.reply
                .send(CommandReply::Result(CommandResult::Status(CommandStatus {
                    command_id: 7,
                    kind,
                    state: if pending {
                        CommandState::Accepted
                    } else {
                        CommandState::Failed
                    },
                    enqueued_tick_ms: 10,
                    deadline_tick_ms: 1010,
                    started_tick_ms: None,
                    completed_tick_ms: None,
                    execution_us: None,
                    main_thread_id: None,
                    failure: (!pending).then_some(darpc_protocol::CommandFailure::NoPath),
                })))
                .unwrap();
        }
    });
    let walk = call(&app, "walk_to", json!({"client":"42","x":1,"y":2})).await;
    assert_eq!(walk["structuredContent"]["state"], "accepted", "{walk}");
    let status = call(
        &app,
        "get_command_status",
        json!({"client":"42","command_id":7}),
    )
    .await;
    assert_eq!(status["isError"], true);
    assert_eq!(status["structuredContent"]["failure"], "no_path");
    worker.join().unwrap();
}

#[test]
fn loopback_server_survives_a_dropped_request_and_shuts_down() {
    let worker = start(
        SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0),
        empty_state(),
        true,
    )
    .unwrap();
    let address = worker.address();
    let mut abandoned = TcpStream::connect(address).unwrap();
    write!(
        abandoned,
        "POST /mcp HTTP/1.1\r\nHost: {address}\r\nContent-Length: 50\r\n\r\n{{"
    )
    .unwrap();
    drop(abandoned);

    let mut client = TcpStream::connect(address).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let body = json!({"jsonrpc":"2.0", "id":1, "method":"tools/call", "params":{"name":"list_clients","arguments":{}}});
    let body = body.to_string();
    write!(client, "POST /mcp HTTP/1.1\r\nHost: {address}\r\nAccept: application/json, text/event-stream\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
    let mut reply = String::new();
    client.read_to_string(&mut reply).unwrap();
    assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
    assert!(
        reply.contains(r#""structuredContent":{"clients":[]}"#),
        "{reply}"
    );
    worker.shutdown().unwrap();
}

#[tokio::test]
async fn legacy_tool_names_use_the_current_validation_and_handlers() {
    let app = enabled(empty_state());
    for (old, new, args) in [
        ("interact", "talk_to_npc", json!({"target":3})),
        (
            "dismiss_dialog",
            "dismiss_message_dialog",
            json!({"revision":1,"id":1}),
        ),
        (
            "select_field_map",
            "select_field_map_destination",
            json!({"revision":1,"destination_index":0}),
        ),
        ("look_at", "look_at_tile", json!({})),
        (
            "get_eligible_items",
            "get_eligible_inventory_items",
            json!({}),
        ),
        ("capture_frame", "take_screenshot", json!({})),
        (
            "respond_dialog",
            "respond_to_dialog",
            json!({"revision":1,"action":"close"}),
        ),
        (
            "respond_group_invite",
            "respond_to_group_invite",
            json!({"invitation_id":1,"action":"decline"}),
        ),
        (
            "respond_exchange",
            "respond_to_exchange",
            json!({"exchange_id":1,"partner":"Aster","action":"cancel"}),
        ),
    ] {
        let mut args = args;
        args["client"] = json!("42");
        let expected = call(&app, new, args.clone()).await;
        assert_eq!(expected["isError"], true, "{new}");
        assert_eq!(call(&app, old, args).await, expected, "{old}");
    }
    routed(
        game_snapshot(),
        "interact",
        json!({"client":"42","target":3}),
        None,
        Some(CommandKind::Interact(3.try_into().unwrap())),
    )
    .await;
}
