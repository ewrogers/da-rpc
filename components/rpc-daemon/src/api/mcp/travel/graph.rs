//! Only explicitly reviewed, directed crossings belong in the route graph.

use super::{ApiError, Position, conflict, storage::Document};
use rmcp::schemars;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

const MAX_EXITS: usize = 4096;
const MAX_HOPS: usize = 32;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(inline)]
pub(in crate::api::mcp) struct Gateway {
    pub(super) approach: Position,
    pub(super) exit: Position,
    pub(super) arrival: Position,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) delayed: bool,
}

impl Gateway {
    fn valid(self) -> bool {
        [self.approach, self.exit, self.arrival]
            .into_iter()
            .all(Position::valid)
            && self.approach.adjacent(self.exit)
            && self.exit.map_id != self.arrival.map_id
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Graph {
    pub(super) exits: Vec<Gateway>,
}

impl Document for Graph {
    const FILE: &'static str = "map-exits.json";
    const ERROR: &'static str = "gateway_store_unavailable";

    fn valid(&self) -> bool {
        let mut seen = BTreeSet::new();
        self.exits.len() <= MAX_EXITS
            && self
                .exits
                .iter()
                .all(|e| e.valid() && seen.insert((e.approach, e.exit)))
    }
}

impl Graph {
    pub(super) fn remove(&mut self, pid: u32, expected: Gateway) -> Result<Gateway, ApiError> {
        let index = self
            .exits
            .iter()
            .position(|gate| *gate == expected)
            .ok_or_else(|| {
                conflict(
                    pid,
                    "stale_gateway",
                    "No exact match. Review get_map_exits again",
                )
            })?;
        Ok(self.exits.remove(index))
    }

    pub(super) fn insert(&mut self, pid: u32, gateway: Gateway) -> Result<(), ApiError> {
        if !gateway.valid() {
            return Err(conflict(
                pid,
                "invalid_gateway",
                "Invalid gateway positions",
            ));
        }
        if let Some(existing) = self
            .exits
            .iter()
            .find(|e| e.approach == gateway.approach && e.exit == gateway.exit)
        {
            return if *existing == gateway {
                Ok(())
            } else {
                Err(conflict(
                    pid,
                    "gateway_conflict",
                    "This step already has a different recorded landing",
                ))
            };
        }
        if self.exits.len() >= MAX_EXITS {
            return Err(conflict(
                pid,
                "gateway_limit",
                "The local gateway list is full",
            ));
        }
        self.exits.push(gateway);
        Ok(())
    }
}

// The first incoming gateway discovered for each map gives the shortest
// route in recording order. Use the same traversal for planning and listing.
fn paths(from: u32, exits: &[Gateway]) -> BTreeMap<u32, (usize, Gateway)> {
    let mut outgoing = BTreeMap::<_, Vec<_>>::new();
    for exit in exits {
        outgoing.entry(exit.exit.map_id).or_default().push(*exit);
    }
    let mut queue = VecDeque::from([(from, 0)]);
    let mut reached = BTreeMap::new();
    while let Some((map, depth)) = queue.pop_front() {
        for exit in outgoing.remove(&map).unwrap_or_default() {
            let next = exit.arrival.map_id;
            if next != from && !reached.contains_key(&next) {
                reached.insert(next, (depth + 1, exit));
                queue.push_back((next, depth + 1));
            }
        }
    }
    reached
}

pub(super) fn reachable(from: u32, exits: &[Gateway]) -> Vec<(usize, u32)> {
    let mut destinations = paths(from, exits)
        .into_iter()
        .filter_map(|(map, (hops, _))| (hops <= MAX_HOPS).then_some((hops, map)))
        .collect::<Vec<_>>();
    destinations.sort_unstable();
    destinations
}

/// Fewest recorded map crossings. The client checks terrain and dynamic
/// obstruction separately on each map. Recording order breaks ties.
pub(super) fn route(
    pid: u32,
    from: u32,
    to: u32,
    exits: &[Gateway],
) -> Result<Vec<Gateway>, ApiError> {
    let reached = paths(from, exits);
    let mut path = Vec::new();
    let mut map = to;
    while map != from {
        let (_, exit) = reached
            .get(&map)
            .ok_or_else(|| conflict(pid, "no_travel_route", "No confirmed route to this map"))?;
        if path.len() >= MAX_HOPS {
            return Err(conflict(
                pid,
                "travel_too_far",
                "Plan a shorter trip of at most 32 crossings",
            ));
        }
        path.push(*exit);
        map = exit.exit.map_id;
    }
    path.reverse();
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edge(from: u32, to: u32, x: i32) -> Gateway {
        Gateway {
            delayed: false,
            approach: Position {
                map_id: from,
                x,
                y: 10,
            },
            exit: Position {
                map_id: from,
                x: x + 1,
                y: 10,
            },
            arrival: Position {
                map_id: to,
                x: 5,
                y: 4,
            },
        }
    }

    #[test]
    fn routes_are_directed_bounded_and_choose_fewest_hops_despite_cycles() {
        let a = edge(1, 2, 8);
        let b = edge(2, 3, 4);
        let c = edge(3, 1, 5);
        assert_eq!(route(1, 1, 3, &[c, b, a]).unwrap(), [a, b]);
        let shortcut = edge(1, 3, 5);
        assert_eq!(route(1, 1, 3, &[c, b, a, shortcut]).unwrap(), [shortcut]);
        assert!(route(1, 3, 1, &[a, b]).is_err());
        assert!(route(1, 1, 1, &[a, b]).unwrap().is_empty());
        let chain = (0..33)
            .map(|from| edge(from, from + 1, 1))
            .collect::<Vec<_>>();
        assert_eq!(reachable(1, &[c, b, a]), [(1, 2), (2, 3)]);
        assert_eq!(reachable(1, &[c, b, a, shortcut]), [(1, 2), (1, 3)]);
        assert_eq!(reachable(0, &chain).last(), Some(&(32, 32)));
        assert_eq!(route(1, 0, 32, &chain).unwrap().len(), 32);
        assert!(route(1, 0, 33, &chain).is_err());
    }

    #[tokio::test]
    async fn persisted_crossings_survive_reopen_and_conflicts_do_not_overwrite_them() {
        use super::super::storage::Store;
        use std::fs;
        let root = std::env::temp_dir().join(format!(
            "darpc-gateway-test-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_micros()
        ));
        let path = root.join("map-exits.json");
        let a = edge(1, 2, 8);
        let b = Gateway {
            delayed: true,
            ..edge(2, 1, 4)
        };
        let store = Store::<Graph>::at(path.clone());
        for gate in [a, a, b] {
            store.update(1, move |g| g.insert(1, gate)).await.unwrap();
        }
        assert!(
            store
                .update(1, |g| g.insert(1, edge(1, 3, 8)))
                .await
                .is_err()
        );
        let reopened = Store::<Graph>::at(path.clone());
        assert_eq!(reopened.read(1).await.unwrap().exits, [a, b]);
        let stale = Gateway {
            delayed: false,
            ..b
        };
        assert!(store.update(1, move |g| g.remove(1, stale)).await.is_err());
        assert_eq!(reopened.read(1).await.unwrap().exits, [a, b]);
        assert_eq!(store.update(1, move |g| g.remove(1, b)).await.unwrap(), b);
        assert_eq!(reopened.read(1).await.unwrap().exits, [a]);
        fs::write(&path, b"broken").unwrap();
        assert!(store.update(1, move |g| g.insert(1, a)).await.is_err());
        assert!(store.update(1, move |g| g.remove(1, a)).await.is_err());
        assert_eq!(fs::read(&path).unwrap(), b"broken");
        assert!(!path.with_extension("tmp").exists());
        fs::remove_dir_all(root).unwrap();
    }
}
