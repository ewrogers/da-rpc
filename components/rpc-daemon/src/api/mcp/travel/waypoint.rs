//! A name always resolves to one reviewed tile, independent of the current map.

use super::{
    ApiError, Position, Server, StatusCode, commands, conflict, current, position, prior_character,
    snapshot, storage::Document,
};
use crate::commands::SnapshotFreshness;
use rmcp::schemars;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

const MAX_WAYPOINTS: usize = 512;

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(in crate::api::mcp) struct NamedWaypoint {
    client: String,
    /// Exact local name, unique across maps ignoring ASCII case. Up to 64 UTF-8 bytes.
    #[schemars(length(min = 1, max = 64))]
    name: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(in crate::api::mcp) struct GetWaypoints {
    client: String,
    /// Optional substring, ignoring ASCII case.
    #[schemars(length(min = 1, max = 64))]
    name: Option<String>,
    map_id: Option<u16>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(in crate::api::mcp) struct Waypoint {
    pub(in crate::api::mcp) name: String,
    pub(in crate::api::mcp) position: Position,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::api::mcp) struct Waypoints {
    pub(super) waypoints: Vec<Waypoint>,
}

pub(super) fn valid_name(name: &str) -> bool {
    (1..=64).contains(&name.len()) && name == name.trim() && !name.chars().any(char::is_control)
}

fn validate(pid: u32, name: &str) -> Result<(), ApiError> {
    if valid_name(name) {
        return Ok(());
    }
    Err(ApiError::new(
        StatusCode::BAD_REQUEST,
        "invalid_waypoint",
        "Use 1 to 64 UTF-8 bytes without control characters or surrounding whitespace",
        Some(pid),
    ))
}

impl Document for Waypoints {
    const FILE: &'static str = "waypoints.json";
    const ERROR: &'static str = "waypoint_store_unavailable";

    fn valid(&self) -> bool {
        let mut seen = BTreeSet::new();
        self.waypoints.len() <= MAX_WAYPOINTS
            && self.waypoints.iter().all(|w| {
                valid_name(&w.name)
                    && w.position.valid()
                    && seen.insert(w.name.to_ascii_lowercase())
            })
    }
}

impl Waypoints {
    fn index(&self, name: &str) -> Option<usize> {
        self.waypoints
            .iter()
            .position(|w| w.name.eq_ignore_ascii_case(name))
    }

    fn insert(&mut self, pid: u32, waypoint: Waypoint) -> Result<Waypoint, ApiError> {
        if let Some(index) = self.index(&waypoint.name) {
            let saved = &self.waypoints[index];
            if saved.position != waypoint.position {
                return Err(conflict(
                    pid,
                    "waypoint_conflict",
                    "This name already points to another tile",
                ));
            }
            return Ok(saved.clone());
        }
        if self.waypoints.len() >= MAX_WAYPOINTS {
            return Err(conflict(
                pid,
                "waypoint_limit",
                "The local waypoint list is full",
            ));
        }
        self.waypoints.push(waypoint.clone());
        Ok(waypoint)
    }

    fn remove(&mut self, pid: u32, name: &str) -> Result<Waypoint, ApiError> {
        let index = self.index(name).ok_or_else(|| missing(pid))?;
        Ok(self.waypoints.remove(index))
    }
}

fn missing(pid: u32) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        "waypoint_not_found",
        "No waypoint matches this name",
        Some(pid),
    )
}

pub(in crate::api::mcp) async fn resolve(
    server: &Server,
    pid: u32,
    name: &str,
) -> Result<Waypoint, ApiError> {
    validate(pid, name)?;
    let saved = server.travel.waypoints.read(pid).await?;
    let index = saved.index(name).ok_or_else(|| missing(pid))?;
    Ok(saved.waypoints[index].clone())
}

pub(in crate::api::mcp) async fn save(
    server: &Server,
    args: NamedWaypoint,
) -> Result<Waypoint, ApiError> {
    let (identity, initial) = snapshot::resolve(&server.state, &args.client)?;
    let pid = identity.pid;
    validate(pid, &args.name)?;
    let here = position(pid, &initial)?;
    if initial.character.as_ref().is_some_and(|ch| ch.is_walking) {
        return Err(conflict(
            pid,
            "waypoint_moving",
            "Stop walking before saving a waypoint",
        ));
    }
    let fresh = commands::snapshot_for(&server.state, identity, SnapshotFreshness::Fresh).await?;
    let latest = current(&server.state, identity)?;
    for check in [&*fresh, &*latest] {
        if prior_character(Some(&initial), check).is_none()
            || Position::read(check) != Some(here)
            || check.character.as_ref().is_some_and(|ch| ch.is_walking)
        {
            return Err(conflict(
                pid,
                "travel_state_changed",
                "Character or position changed before saving",
            ));
        }
    }
    let waypoint = Waypoint {
        name: args.name,
        position: here,
    };
    server
        .travel
        .waypoints
        .update(pid, move |data| data.insert(pid, waypoint))
        .await
}

pub(in crate::api::mcp) async fn list(
    server: &Server,
    args: GetWaypoints,
) -> Result<Waypoints, ApiError> {
    let (identity, _) = snapshot::resolve(&server.state, &args.client)?;
    if let Some(name) = &args.name {
        validate(identity.pid, name)?;
    }
    let filter = args.name.map(|s| s.to_ascii_lowercase());
    let mut data = server.travel.waypoints.read(identity.pid).await?;
    data.waypoints.retain(|w| {
        args.map_id
            .is_none_or(|id| w.position.map_id == u32::from(id))
            && filter
                .as_ref()
                .is_none_or(|s| w.name.to_ascii_lowercase().contains(s))
    });
    Ok(data)
}

pub(in crate::api::mcp) async fn delete(
    server: &Server,
    args: NamedWaypoint,
) -> Result<Waypoint, ApiError> {
    let (identity, _) = snapshot::resolve(&server.state, &args.client)?;
    let pid = identity.pid;
    validate(pid, &args.name)?;
    server
        .travel
        .waypoints
        .update(pid, move |data| data.remove(pid, &args.name))
        .await
}

#[cfg(test)]
mod tests {
    use super::super::storage::Store;
    use super::*;
    use std::fs;

    #[tokio::test]
    async fn persisted_waypoints_survive_reopening_and_invalid_files_are_preserved() {
        let root = std::env::temp_dir().join(format!(
            "darpc-waypoints-test-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_micros()
        ));
        let path = root.join(Waypoints::FILE);
        let store = Store::<Waypoints>::at(path.clone());
        let saved = store
            .update(1, |data| {
                data.insert(
                    1,
                    Waypoint {
                        name: "Bank".into(),
                        position: Position {
                            map_id: 3001,
                            x: 9,
                            y: 10,
                        },
                    },
                )
            })
            .await
            .unwrap();
        let reopened = Store::<Waypoints>::at(path.clone());
        assert_eq!(
            reopened.read(1).await.unwrap().waypoints,
            std::slice::from_ref(&saved)
        );
        assert_eq!(
            reopened
                .update(1, |data| data.remove(1, "BANK"))
                .await
                .unwrap(),
            saved
        );
        assert!(store.read(1).await.unwrap().waypoints.is_empty());

        let duplicate = Waypoint {
            name: "bank".into(),
            ..saved.clone()
        };
        let bytes = serde_json::to_vec(&Waypoints {
            waypoints: vec![saved, duplicate],
        })
        .unwrap();
        fs::write(&path, &bytes).unwrap();
        assert!(store.read(1).await.is_err());
        assert!(
            store
                .update(1, |data| data.remove(1, "Bank"))
                .await
                .is_err()
        );
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert!(!path.with_extension("tmp").exists());
        fs::remove_dir_all(root).unwrap();
    }
}
