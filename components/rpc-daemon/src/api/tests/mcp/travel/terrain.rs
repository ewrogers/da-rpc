use super::*;

pub(super) struct Fixture(PathBuf);
impl Fixture {
    pub(super) fn new() -> Self {
        let root = map_directory();
        let dir = root.join("maps");
        std::fs::create_dir_all(&dir).unwrap();
        // Synthetic archive with one entry followed by the legacy end marker.
        let mut archive = 2u32.to_le_bytes().to_vec();
        archive.extend(38u32.to_le_bytes());
        archive.extend(b"SoTp.DaT\0\0\0\0\0");
        archive.extend(41u32.to_le_bytes());
        archive.extend([0; 13]);
        archive.extend([0x8f, 0x80, 1]);
        std::fs::write(root.join("ia.dat"), archive).unwrap();
        let mut data = vec![0; 100 * 80 * 6];
        for (x, y, left, right) in [
            (11usize, 21usize, 1u16, 0u16),
            (10, 22, 0, 1),
            (12, 22, 10000, 2),
            (13, 23, 3, 0),
            (14, 23, 60000, 0),
        ] {
            let start = 6 * (100 * y + x);
            data[start..start + 2].copy_from_slice(&1u16.to_le_bytes());
            data[start + 2..start + 4].copy_from_slice(&left.to_le_bytes());
            data[start + 4..start + 6].copy_from_slice(&right.to_le_bytes());
        }
        std::fs::write(dir.join("lod3001.map"), data).unwrap();
        Self(root)
    }
    pub(super) fn client(&self) -> Client {
        let c = Client::new();
        assert!(c.state.set_maps_directory_if_unset(self.0.join("maps")));
        c
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

fn path(x: i32, y: i32) -> Value {
    json!({"map_id":3001,"tiles":[{"x":11,"y":22},{"x":x,"y":y}]})
}

#[tokio::test]
async fn area_combines_static_layers_occupancy_and_unknown_flags() {
    let f = Fixture::new();
    let c = f.client();
    let result = c
        .tool("get_map_area", json!({"x":10,"y":20,"width":5,"height":4}))
        .await;
    let tiles = result["tiles"].as_array().unwrap();
    assert_eq!(tiles.len(), 20);
    assert_eq!(tiles[0]["occupied"], true);
    assert_eq!(tiles[0]["walkable"], false);
    for i in [6, 10] {
        assert_eq!(tiles[i]["static_blocked"], true);
    }
    assert_eq!(tiles[12]["walkable"], true);
    assert_eq!(tiles[13]["static_blocked"], false);
    assert_eq!(tiles[13]["walkable"], Value::Null);
    for i in [18, 19] {
        assert_eq!(tiles[i]["static_blocked"], Value::Null);
    }
    for args in [
        json!({"x":99,"y":79,"width":2,"height":1}),
        json!({"x":0,"y":0,"width":17,"height":1}),
    ] {
        assert_eq!(
            c.tool("get_map_area", args).await["error"]["code"],
            "invalid_travel"
        );
    }
}

#[tokio::test]
async fn previews_validate_routes_and_never_submit_movement() {
    let f = Fixture::new();
    let c = f.client();
    let plan = c.tool("plan_walk", json!({"x":13,"y":22})).await;
    assert_eq!(plan["steps"], 2, "{plan}");
    assert_eq!(plan["unknown"], json!([{"x":13,"y":22}]));
    let checked = c
        .tool(
            "check_walk_route",
            json!({"map_id":3001,"tiles":plan["tiles"]}),
        )
        .await;
    assert_eq!(checked["clear"], Value::Null, "{checked}");
    assert_eq!(checked["unknown"], plan["unknown"]);
    let blocked = c.tool("check_walk_route", path(11, 21)).await;
    assert_eq!(blocked["first_blocked"]["static_blocked"], true);
    assert_eq!(blocked["clear"], false);
    assert_eq!(
        c.tool("check_walk_route", path(12, 21)).await["error"]["code"],
        "invalid_route"
    );
    assert_eq!(
        c.tool("plan_walk", json!({"x":11,"y":21})).await["error"]["code"],
        "no_walk_route"
    );
    let nearest = c
        .tool("find_nearest_walkable_tile", json!({"x":11,"y":21}))
        .await;
    assert_eq!(nearest["steps"], 0, "{nearest}");
    assert_eq!(nearest["distance_to_target"], 1);
    assert!(c.requests.try_recv().is_err());
}

#[tokio::test]
async fn saved_exits_are_opt_in_and_plans_detour() {
    let f = Fixture::new();
    let mut c = f.client();
    c.learn(3001, 3002).await;
    c.commit(vec![arrived(3001, 11, 22)]);
    let a = c.tool("plan_walk", json!({"x":13,"y":22})).await;
    // The two unknown static IDs south of the target also require a detour.
    assert_eq!(a["steps"], 10, "{a}");
    let b = c
        .tool("plan_walk", json!({"x":13,"y":22,"allow_exits":true}))
        .await;
    assert_eq!(b["steps"], 2);
    let r = c.tool("check_walk_route", path(12, 22)).await;
    assert_eq!(r["first_blocked"]["exit"], true);
}

#[tokio::test]
async fn waits_distinguish_known_empty_blocked_and_unseen() {
    let f = Fixture::new();
    let c = f.client();
    for (name, mut args) in [
        ("tile_walkable", json!({"x":12,"y":22})),
        ("tile_blocked", json!({"x":10,"y":22})),
        ("route_clear", path(12, 22)),
        ("route_blocked", path(11, 21)),
    ] {
        args["condition"] = json!(name);
        args["timeout_ms"] = json!(500);
        let hit = c.tool("wait_for", args).await;
        assert_eq!(hit["condition"], name, "{hit}");
        assert_eq!(hit["map_id"], 3001);
    }
    for name in ["tile_blocked", "tile_walkable"] {
        let r = c
            .tool(
                "wait_for",
                json!({"condition":name,"x":14,"y":22,"timeout_ms":60}),
            )
            .await;
        assert_eq!(r["error"]["code"], "wait_timeout", "{r}");
    }
}

#[tokio::test]
async fn route_wait_tracks_only_remaining_steps_and_fails_on_map_change() {
    let f = Fixture::new();
    for map in [3001, 3002] {
        let mut c = f.client();
        let app = c.app.clone();
        let args = json!({"client":"42","condition":"route_clear","map_id":3001,"tiles":[{"x":11,"y":22},{"x":12,"y":22},{"x":13,"y":22}],"timeout_ms":1200});
        let (r, ()) = tokio::join!(call(&app, "wait_for", args), async {
            observations::subscribed(&c.state, 1).await;
            c.commit(vec![arrived(map, 12, 22)]);
        });
        let hit = &r["structuredContent"];
        if map == 3001 {
            assert_eq!(hit["route"]["clear"], true, "{r}");
        } else {
            assert_eq!(hit["error"]["code"], "map_changed", "{r}");
        }
    }
}

#[tokio::test]
async fn missing_or_short_files_never_create_clear_terrain() {
    for name in ["ia.dat", "maps/lod3001.map"] {
        let f = Fixture::new();
        let c = f.client();
        std::fs::write(f.0.join(name), [0; 3]).unwrap();
        let r = c.tool("check_walk_route", path(12, 22)).await;
        assert_eq!(r["unknown"].as_array().unwrap().len(), 1);
        assert_eq!(
            c.tool("plan_walk", json!({"x":12,"y":22})).await["error"]["code"],
            "terrain_unavailable"
        );
    }
}

#[tokio::test]
async fn an_actor_entering_the_route_wakes_the_wait_and_changes_the_plan() {
    let f = Fixture::new();
    let mut c = f.client();
    let app = c.app.clone();
    let mut scene = idle();
    let ModelWorldObject::Creature { y, .. } = &mut scene.objects.as_mut().unwrap()[2] else {
        unreachable!()
    };
    *y = 22;
    let mut args = path(12, 22);
    args["client"] = json!("42");
    args["condition"] = json!("route_blocked");
    args["timeout_ms"] = json!(1000);
    let (r, ()) = tokio::join!(call(&app, "wait_for", args), async {
        observations::subscribed(&c.state, 1).await;
        commit_change(&c.state, &mut c.registry, observations::replacement(scene));
    });
    assert_eq!(
        r["structuredContent"]["route"]["first_blocked"]["occupied"], true,
        "{r}"
    );
    let goal = json!({"x":12,"y":22});
    assert_eq!(
        c.tool("plan_walk", goal.clone()).await["error"]["code"],
        "no_walk_route"
    );
    assert_eq!(
        c.tool("find_nearest_walkable_tile", goal).await["destination"],
        json!({"x":11,"y":22})
    );
}
