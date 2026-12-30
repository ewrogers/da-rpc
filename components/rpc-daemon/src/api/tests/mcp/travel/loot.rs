use super::*;
use darpc_model::{ObjectUpdate, StatusUpdate};
use observations::{batch, replacement, wait_during};

fn drop_at(id: u32, x: i32) -> ModelWorldObject {
    ModelWorldObject::Item {
        id,
        sprite: 300,
        dye_color: 5,
        x,
        y: 22,
        z_index: 0,
    }
}
fn set_drops(c: &mut Client, items: Vec<ModelWorldObject>) {
    let mut s = c.snapshot();
    s.objects = Some(items);
    commit_change(&c.state, &mut c.registry, replacement(s));
}

#[tokio::test]
async fn search_filters_before_limiting_and_reports_all_drops_on_the_tile() {
    let mut c = Client::new();
    let mut other = drop_at(7, 12);
    if let ModelWorldObject::Item { sprite, .. } = &mut other {
        *sprite = 301
    }
    set_drops(&mut c, vec![drop_at(4, 13), other, drop_at(5, 12)]);
    let found = c
        .tool(
            "find_ground_items",
            json!({"sprite":300,"dye_color":5,"limit":1,"max_distance":1}),
        )
        .await;
    assert_eq!(found["items"][0]["object_id"], 5, "{found}");
    assert_eq!(found["items"][0]["items_on_tile"], 2);
    let found = c.tool("find_ground_items", json!({"x":13,"y":22})).await;
    assert_eq!(found["items"][0]["object_id"], 4);
    let check = c.tool("check_pickup", json!({"object_id":5})).await;
    assert_eq!(check["ready"], false);
    assert_eq!(check["in_range"], true);
    assert_eq!(check["available_slots"], 58);
    let missing = c.tool("check_pickup", json!({"object_id":99})).await;
    assert_eq!(missing["visible"], false);
    let r = c.tool("collect_ground_item", json!({"object_id":5})).await;
    assert_eq!(r["error"]["code"], "stacked_ground_items", "{r}");
    assert!(c.requests.try_recv().is_err());
}

#[tokio::test]
async fn capacity_and_waits_exclude_gold_and_distinguish_unknown_inventory() {
    let mut c = Client::new();
    let mut s = c.snapshot();
    let ch = s.character.as_mut().unwrap();
    let sample = ch.inventory.as_ref().unwrap()[0].clone();
    ch.inventory = Some(vec![
        sample.clone(),
        ModelInventoryItem {
            slot: 60,
            ..sample.clone()
        },
    ]);
    commit_change(&c.state, &mut c.registry, replacement(s.clone()));
    let cap = c.tool("get_inventory_capacity", json!({})).await;
    assert_eq!(cap["available_slots"], 58, "{cap}");
    assert_eq!(cap["remaining_weight"], 35);
    for mut args in [
        json!({"condition":"inventory_space_available","min_slots":58}),
        json!({"condition":"weight_above","threshold":24}),
        json!({"condition":"weight_below","threshold":26}),
        json!({"condition":"ground_item_in_range","object_id":4,"distance":4}),
        json!({"condition":"ground_item_out_of_range","object_id":4,"distance":3}),
    ] {
        args["timeout_ms"] = json!(100);
        let result = c.tool("wait_for", args.clone()).await;
        assert_eq!(result["condition"], args["condition"], "{result}");
    }
    let ch = s.character.as_mut().unwrap();
    ch.inventory = Some(
        (1..=59)
            .map(|slot| ModelInventoryItem {
                slot,
                ..sample.clone()
            })
            .collect(),
    );
    ch.weight = ch.max_weight;
    commit_change(&c.state, &mut c.registry, replacement(s.clone()));
    for condition in ["inventory_full", "weight_full"] {
        let r = c
            .tool("wait_for", json!({"condition":condition,"timeout_ms":100}))
            .await;
        assert_eq!(r["condition"], condition, "{r}");
    }
    let full = c.tool("collect_ground_item", json!({"object_id":4})).await;
    assert_eq!(full["error"]["code"], "inventory_full");
    s.character.as_mut().unwrap().inventory = None;
    commit_change(&c.state, &mut c.registry, replacement(s));
    for args in [
        json!({"condition":"inventory_full","timeout_ms":100}),
        json!({"condition":"weight_above","threshold":60,"timeout_ms":100}),
        json!({"condition":"ground_item_out_of_range","object_id":999,"timeout_ms":100}),
    ] {
        let r = c.tool("wait_for", args).await;
        assert_eq!(r["error"]["code"], "wait_timeout", "{r}");
    }
    assert!(c.requests.try_recv().is_err());
}

#[tokio::test]
async fn outgoing_pickup_is_filtered_by_tile() {
    let events = [11, 12].map(|x| {
        StateUpdate::Action(ActionUpdate::ItemPickedUp {
            destination_slot: 7,
            position: ModelTilePosition { x, y: 22 },
        })
    });
    let r = wait_during(
        json!({"client":"42","condition":"pickup_submitted","x":12,"y":22,"timeout_ms":500}),
        vec![batch(events.into())],
    )
    .await;
    assert_eq!(r["destination_slot"], 7, "{r}");
    assert_eq!(r["observation"]["event_sequence"], 4);
}

#[tokio::test]
async fn fresh_read_rejects_moved_or_newly_stacked_drop() {
    for (items, code) in [
        (vec![drop_at(4, 11)], "ground_item_changed"),
        (vec![drop_at(4, 12), drop_at(8, 12)], "stacked_ground_items"),
    ] {
        let mut c = Client::new();
        set_drops(&mut c, vec![drop_at(4, 12)]);
        let (r, ()) = tokio::join!(
            c.tool("collect_ground_item", json!({"object_id":4})),
            async {
                let request = c.receive().await;
                let mut fresh = c.snapshot();
                fresh.objects = Some(items);
                request
                    .reply
                    .send(CommandReply::Snapshot(Box::new(fresh)))
                    .unwrap();
            }
        );
        assert_eq!(r["error"]["code"], code, "{r}");
        assert!(c.requests.try_recv().is_err());
    }
}

#[tokio::test]
async fn approach_then_pickup_captures_gold_even_before_command_reply() {
    let f = terrain::Fixture::new();
    let mut c = f.client();
    set_drops(&mut c, vec![drop_at(4, 13)]);
    let app = c.app.clone();
    let (result, ()) = tokio::join!(
        call(
            &app,
            "collect_ground_item",
            json!({"client":"42","object_id":4})
        ),
        async {
            c.walk(step(3001)).await;
            c.commit(vec![
                started(),
                at_door(),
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
            let req = c.receive().await;
            let kind = CommandKind::PickupItem(TilePosition { x: 13, y: 22 });
            assert!(
                matches!(req.operation,ClientOperation::Command(CommandOperation::Submit{kind:k,..}) if k==kind)
            );
            c.commit(vec![StateUpdate::Object(ObjectUpdate::Disappeared(
                drop_at(4, 13),
            ))]);
            c.commit(vec![StateUpdate::Status(StatusUpdate {
                gold: Some(100),
                ..Default::default()
            })]);
            req.reply.send(accepted(kind)).unwrap();
        }
    );
    let r = &result["structuredContent"];
    assert_eq!(r["evidence"]["gold_delta"], 1, "{result}");
    assert_eq!(r["evidence"]["target_disappeared"], true);
    assert_eq!(r["command"]["command_id"], 13);
    assert!(c.requests.try_recv().is_err());
}

#[tokio::test]
async fn disappearance_requires_a_gain_and_inventory_updates_can_arrive_later() {
    for gained in [true, false] {
        let mut c = Client::new();
        set_drops(&mut c, vec![drop_at(4, 11)]);
        let app = c.app.clone();
        let (result, ()) = tokio::join!(
            call(
                &app,
                "collect_ground_item",
                json!({"client":"42","object_id":4})
            ),
            async {
                c.refresh().await;
                let request = c.receive().await;
                let kind = CommandKind::PickupItem(TilePosition { x: 11, y: 22 });
                assert!(
                    matches!(request.operation,ClientOperation::Command(CommandOperation::Submit{kind:k,..}) if k==kind)
                );
                request.reply.send(accepted(kind)).unwrap();
                c.commit(vec![StateUpdate::Object(ObjectUpdate::Disappeared(
                    drop_at(4, 11),
                ))]);
                if gained {
                    let mut s = c.snapshot();
                    s.character.as_mut().unwrap().inventory.as_mut().unwrap()[0].quantity += 1;
                    commit_change(&c.state, &mut c.registry, replacement(s));
                }
            }
        );
        let r = &result["structuredContent"];
        assert_eq!(
            r["outcome"],
            if gained {
                "gain_observed"
            } else {
                "unconfirmed"
            },
            "{result}"
        );
        assert_eq!(r["evidence"]["inventory_quantity_delta"], i32::from(gained));
        assert!(c.requests.try_recv().is_err());
    }
}
