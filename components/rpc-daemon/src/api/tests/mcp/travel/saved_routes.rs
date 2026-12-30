use super::terrain::Fixture;
use super::*;

fn path() -> Value {
    json!({"name":"Bank","map_id":3001,"tiles":[{"x":11,"y":22},{"x":12,"y":22}]})
}

async fn recording_wait(c: &Client, id: &Value, condition: &str) -> Value {
    let result = c
        .tool(
            "wait_for",
            json!({"condition":condition,"recording_id":id,"timeout_ms":1500}),
        )
        .await;
    assert_eq!(result["condition"], condition, "{result}");
    assert_eq!(result["recording_id"], *id);
    result
}

#[tokio::test]
async fn record_save_inspect_delete_and_replay() {
    let mut c = Client::new();
    let start = c.tool("record_route", json!({"action":"start"})).await;
    let id = &start["recording_id"];
    assert!(id.is_number(), "{start}");
    recording_wait(&c, id, "route_recording_started").await;
    assert_eq!(
        c.tool("record_route", json!({"action":"start"})).await["error"]["code"],
        "recording_busy"
    );
    assert_eq!(
        c.tool("record_route", json!({"action":"stop","recording_id":1}))
            .await["error"]["code"],
        "recording_unavailable"
    );
    c.commit(vec![at_door(), at_door()]);
    let (rec, ()) = tokio::join!(
        c.tool("record_route", json!({"action":"stop","recording_id":id})),
        c.refresh()
    );
    assert_eq!(rec["state"], "stopped", "{rec}");
    assert_eq!(
        recording_wait(&c, id, "route_recording_stopped").await["tiles"],
        path()["tiles"]
    );
    let saved = c
        .tool("save_route", json!({"name":"Bank","recording_id":id}))
        .await;
    assert_eq!(saved["steps"], 1, "{saved}");
    let list = c.tool("get_routes", json!({})).await;
    assert!(list["routes"][0].get("tiles").is_none());
    assert_eq!(list["routes"][0]["name"], "Bank");
    let detail = c.tool("get_routes", json!({"name":"BANK"})).await;
    assert_eq!(detail["routes"][0]["tiles"], path()["tiles"]);
    assert_eq!(
        c.tool("walk_route", json!({"route":"Bank"})).await["error"]["code"],
        "invalid_route"
    );
    let deleted = c.tool("delete_route", json!({"name":"bank"})).await;
    for (condition, change) in [("route_saved", saved), ("route_deleted", deleted)] {
        let result=c.tool("wait_for",json!({"condition":condition,"change_id":change["change_id"],"name":"BANK","timeout_ms":500})).await;
        assert_eq!(result["condition"], condition, "{result}");
        assert_eq!(result["name"], "Bank");
    }
    assert_eq!(c.tool("get_routes", json!({})).await["routes"], json!([]));
    assert!(c.requests.try_recv().is_err());
}

#[tokio::test]
async fn discontinuities_never_produce_a_saveable_recording() {
    for (updates, reason) in [
        (vec![arrived(3002, 12, 22)], "map_changed"),
        (
            vec![StateUpdate::Location(LocationUpdate {
                x: 20,
                y: 22,
                map: None,
            })],
            "position_jump",
        ),
        (
            vec![
                at_door(),
                StateUpdate::Location(LocationUpdate {
                    x: 11,
                    y: 22,
                    map: None,
                }),
            ],
            "repeated_tile",
        ),
    ] {
        let mut c = Client::new();
        let start = c.tool("record_route", json!({"action":"start"})).await;
        let id = &start["recording_id"];
        c.commit(updates);
        let result = recording_wait(&c, id, "route_recording_interrupted").await;
        assert_eq!(result["reason"], reason);
        assert_eq!(
            c.tool("save_route", json!({"name":"bad","recording_id":id}))
                .await["error"]["code"],
            "recording_unavailable"
        );
        assert!(c.requests.try_recv().is_err());
    }
}

#[tokio::test]
async fn exact_walk_and_patrol_resolve_the_same_saved_tiles() {
    let f = Fixture::new();
    let mut c = f.client();
    let saved = c.tool("save_route", path()).await;
    assert_eq!(saved["steps"], 1, "{saved}");
    let named = json!({"route":"BANK"});
    let (result, ()) = tokio::join!(
        c.tool("walk_route", named.clone()),
        c.accept_walk(step(3001))
    );
    assert_eq!(result["state"], "accepted");
    let plan = c.tool("plan_patrol", named.clone()).await;
    assert_eq!(plan["legs"][1]["steps"], 1, "{plan}");
    let j = c.tool("start_patrol", named).await;
    c.walk(step(3001)).await;
    c.commit(vec![obstruction(OURS)]);
    let stopped = c
        .tool(
            "wait_for",
            json!({"condition":"patrol_blocked","patrol_id":j["patrol_id"],"timeout_ms":1500}),
        )
        .await;
    assert_eq!(stopped["condition"], "patrol_blocked");
    c.commit(vec![arrived(3002, 11, 22)]);
    for name in ["walk_route", "start_patrol", "plan_patrol"] {
        assert!(c.tool(name, json!({"route":"Bank"})).await["error"].is_object());
    }
    assert!(c.requests.try_recv().is_err());
}

#[tokio::test]
async fn reject_invalid_paths_and_conflicting_names() {
    let c = Client::new();
    assert_eq!(c.tool("save_route", path()).await["steps"], 1);
    for tiles in [
        json!([]),
        json!([{"x":11,"y":22},{"x":13,"y":22}]),
        json!([{"x":11,"y":22},{"x":11,"y":23},{"x":11,"y":22}]),
        json!([{"x":99,"y":22},{"x":100,"y":22}]),
    ] {
        assert!(
            c.tool(
                "save_route",
                json!({"name":"New","map_id":3001,"tiles":tiles})
            )
            .await["error"]
                .is_object()
        );
    }
    let mut other = path();
    other["name"] = json!("bank");
    other["tiles"][1] = json!({"x":11,"y":23});
    assert_eq!(
        c.tool("save_route", other).await["error"]["code"],
        "route_conflict"
    );
    assert_eq!(
        c.tool("get_routes", json!({"name":"bank"})).await["routes"][0]["tiles"],
        path()["tiles"]
    );
}

#[tokio::test]
async fn a_snapshot_alone_cannot_bridge_missing_movement() {
    let mut c = Client::new();
    let start = c.tool("record_route", json!({"action":"start"})).await;
    let mut s = c.snapshot();
    s.character.as_mut().unwrap().location.as_mut().unwrap().x = Some(12);
    s.revision += 1;
    commit_change(&c.state, &mut c.registry, observations::replacement(s));
    let interrupted =
        recording_wait(&c, &start["recording_id"], "route_recording_interrupted").await;
    assert_eq!(interrupted["reason"], "unobserved_movement");
}

#[tokio::test]
async fn recording_handles_linked_redraw_and_late_position_commit() {
    for late in [false, true] {
        let mut c = Client::new();
        let start = c.tool("record_route", json!({"action":"start"})).await;
        c.commit(vec![planned(), started()]);
        c.redraw(3001, if late { HERE } else { DOOR }, OURS);
        if late {
            let mut s = c.snapshot();
            s.character.as_mut().unwrap().location.as_mut().unwrap().x = Some(12);
            s.revision += 1;
            commit_change(&c.state, &mut c.registry, observations::replacement(s));
        }
        let (rec, ()) = tokio::join!(
            c.tool(
                "record_route",
                json!({"action":"stop","recording_id":start["recording_id"]})
            ),
            c.refresh()
        );
        assert_eq!(rec["state"], "stopped", "{rec}");
        assert_eq!(rec["tiles"], path()["tiles"]);
    }
}

#[tokio::test]
async fn recording_rejects_unrelated_redraw_or_skipped_tiles() {
    for (tile, source) in [
        (DOOR, ActionSource::Client),
        (ModelTilePosition { x: 13, y: 22 }, OURS),
    ] {
        let mut c = Client::new();
        let start = c.tool("record_route", json!({"action":"start"})).await;
        c.commit(vec![planned(), started()]);
        c.redraw(3001, tile, source);
        recording_wait(&c, &start["recording_id"], "route_recording_interrupted").await;
    }
}
