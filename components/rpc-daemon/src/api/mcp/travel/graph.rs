//! Only explicitly reviewed, directed crossings belong in the route graph.

use super::{ApiError, Position, conflict};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, VecDeque},
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

const MAX_EXITS: usize = 4096;
const MAX_BYTES: u64 = 1024 * 1024;
const MAX_HOPS: usize = 32;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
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
struct Graph {
    exits: Vec<Gateway>,
}

impl Graph {
    fn read(path: &Path) -> io::Result<Self> {
        let file = match File::open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e),
        };
        let mut bytes = Vec::new();
        file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
        let invalid = || io::Error::from(io::ErrorKind::InvalidData);
        if bytes.len() as u64 > MAX_BYTES {
            return Err(invalid());
        }
        let graph: Self = serde_json::from_slice(&bytes)?;
        let mut seen = std::collections::BTreeSet::new();
        if graph.exits.len() > MAX_EXITS
            || graph
                .exits
                .iter()
                .any(|e| !e.valid() || !seen.insert((e.approach, e.exit)))
        {
            return Err(invalid());
        }
        Ok(graph)
    }

    fn insert(&mut self, pid: u32, gateway: Gateway) -> Result<(), ApiError> {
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

// Use an exclusive sibling file so concurrent daemons cannot both overwrite
// the same previous graph. Re-read the latest graph after acquiring it.
fn persist(pid: u32, path: &Path, gateway: Gateway) -> Result<(), ApiError> {
    let failed = |_| storage_error(pid);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(failed)?;
    }
    let tmp = path.with_extension("tmp");
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&tmp)
        .map_err(failed)?;
    let result = (|| {
        let mut graph = Graph::read(path).map_err(failed)?;
        graph.insert(pid, gateway)?;
        let bytes = serde_json::to_vec(&graph).map_err(|_| storage_error(pid))?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(storage_error(pid));
        }
        file.write_all(&bytes).map_err(failed)?;
        file.sync_all().map_err(failed)?;
        drop(file);
        fs::rename(&tmp, path).map_err(failed)
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

fn storage_error(pid: u32) -> ApiError {
    conflict(
        pid,
        "gateway_store_unavailable",
        "Check the local map exit file and its directory",
    )
}

#[derive(Clone)]
pub(super) struct Store {
    path: Option<PathBuf>,
    lock: Arc<Mutex<Graph>>,
}

impl Default for Store {
    fn default() -> Self {
        Self {
            path: std::env::var_os("LOCALAPPDATA")
                .filter(|_| !cfg!(test))
                .map(|root| PathBuf::from(root).join("daRPC").join("map-exits.json")),
            lock: Arc::default(),
        }
    }
}

impl Store {
    // File I/O and serialization are off the async executor. Tests never touch
    // the user's graph, including when run on the native Windows desktop.
    pub(super) async fn access(
        &self,
        pid: u32,
        add: Option<Gateway>,
    ) -> Result<Vec<Gateway>, ApiError> {
        let store = self.clone();
        tokio::task::spawn_blocking(move || {
            let mut local = store.lock.lock().map_err(|_| storage_error(pid))?;
            if let Some(path) = &store.path {
                if let Some(gateway) = add {
                    persist(pid, path, gateway)?;
                    return Ok(Vec::new());
                }
                return Graph::read(path)
                    .map(|g| g.exits)
                    .map_err(|_| storage_error(pid));
            }
            if !cfg!(test) {
                return Err(storage_error(pid));
            }
            if let Some(gateway) = add {
                local.insert(pid, gateway)?;
            }
            Ok(local.exits.clone())
        })
        .await
        .map_err(|_| storage_error(pid))?
    }
}

/// Fewest recorded map crossings. The client checks terrain and dynamic
/// obstruction separately on each map. Recording order breaks ties.
pub(super) fn route(
    pid: u32,
    from: u32,
    to: u32,
    exits: &[Gateway],
) -> Result<Vec<Gateway>, ApiError> {
    let mut outgoing = BTreeMap::<_, Vec<_>>::new();
    for exit in exits {
        outgoing.entry(exit.exit.map_id).or_default().push(*exit);
    }
    let mut queue = VecDeque::from([from]);
    let mut reached = BTreeMap::new();
    while let Some(map) = queue.pop_front() {
        if map == to {
            break;
        }
        for exit in outgoing.remove(&map).unwrap_or_default() {
            let next = exit.arrival.map_id;
            if next != from && !reached.contains_key(&next) {
                reached.insert(next, exit);
                queue.push_back(next);
            }
        }
    }
    let mut path = Vec::new();
    let mut map = to;
    while map != from {
        let exit = reached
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
        assert_eq!(route(1, 0, 32, &chain).unwrap().len(), 32);
        assert!(route(1, 0, 33, &chain).is_err());
    }

    #[test]
    fn persisted_crossings_survive_reopen_and_conflicts_do_not_overwrite_them() {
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
        persist(1, &path, a).unwrap();
        persist(1, &path, a).unwrap();
        persist(1, &path, b).unwrap();
        assert!(persist(1, &path, edge(1, 3, 8)).is_err());
        assert_eq!(Graph::read(&path).unwrap().exits, [a, b]);
        fs::write(&path, b"broken").unwrap();
        assert!(persist(1, &path, a).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"broken");
        assert!(!path.with_extension("tmp").exists());
        fs::remove_dir_all(root).unwrap();
    }
}
