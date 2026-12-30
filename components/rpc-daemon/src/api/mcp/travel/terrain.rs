//! Read-only estimates from the local map cache, confirmed exits and tracked actors.
//! Only a submitted walk runs the client's live collision checks.
mod files;

use super::{
    ApiError, ClientSnapshot, Destination, Server, conflict, current, invalid, movement, position,
    snapshot, tile,
};
use crate::state::ObservationMetadata;
use darpc_protocol::MAX_WALK_ROUTE_TILES;
use rmcp::schemars;
use serde::{Deserialize, Serialize};
use std::collections::{HashSet, VecDeque};

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(in crate::api::mcp) struct Area {
    client: String,
    /// Left column, inclusive.
    #[schemars(range(min = 0))]
    x: i32,
    /// Top row, inclusive.
    #[schemars(range(min = 0))]
    y: i32,
    #[schemars(range(min = 1, max = 16))]
    width: u8,
    #[schemars(range(min = 1, max = 16))]
    height: u8,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(in crate::api::mcp) struct Goal {
    client: String,
    #[schemars(range(min = 0))]
    x: i32,
    #[schemars(range(min = 0))]
    y: i32,
    /// Permit stepping onto saved exits, including timed doors.
    #[serde(default)]
    allow_exits: bool,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(inline)]
pub(in crate::api::mcp) struct Route {
    map_id: u16,
    #[schemars(length(min=1,max=MAX_WALK_ROUTE_TILES))]
    tiles: Vec<Destination>,
    #[serde(default)]
    allow_exits: bool,
}

impl Route {
    pub(in crate::api::mcp) fn validate(
        &self,
        pid: u32,
        s: &ClientSnapshot,
    ) -> Result<(), ApiError> {
        movement::validate_route(
            pid,
            s,
            &movement::RouteOptions {
                map_id: self.map_id.into(),
                tiles: self.tiles.clone(),
            },
        )
        .map(|_| ())
    }
}

#[derive(Deserialize, schemars::JsonSchema)]
#[schemars(extend("unevaluatedProperties"=false))]
pub(in crate::api::mcp) struct Check {
    client: String,
    #[serde(flatten)]
    route: Route,
}

#[derive(Serialize)]
pub(in crate::api::mcp) struct Reading<T> {
    observation: ObservationMetadata,
    map_id: u32,
    #[serde(flatten)]
    data: T,
}

#[derive(Serialize)]
pub(in crate::api::mcp) struct Cell {
    #[serde(flatten)]
    tile: Destination,
    static_blocked: Option<bool>,
    occupied: Option<bool>,
    exit: bool,
    walkable: Option<bool>,
}

#[derive(Serialize)]
pub(in crate::api::mcp) struct Region {
    width: u8,
    height: u8,
    tiles: Vec<Cell>,
}

#[derive(Serialize)]
pub(in crate::api::mcp) struct Report {
    pub(in crate::api::mcp) clear: Option<bool>,
    first_blocked: Option<Cell>,
    unknown: Vec<Destination>,
}

#[derive(Serialize)]
pub(in crate::api::mcp) struct Plan {
    destination: Destination,
    distance_to_target: u32,
    steps: usize,
    pub(super) tiles: Vec<Destination>,
    #[serde(flatten)]
    report: Report,
}

pub(in crate::api::mcp) struct Terrain {
    id: u32,
    width: i32,
    height: i32,
    walls: Option<Vec<Option<bool>>>,
    exits: HashSet<(i32, i32)>,
}

impl Terrain {
    pub(in crate::api::mcp) async fn load(
        server: &Server,
        pid: u32,
        s: &ClientSnapshot,
    ) -> Result<Self, ApiError> {
        let here = position(pid, s)?;
        let map = s
            .character
            .as_ref()
            .and_then(|c| c.location.as_ref())
            .ok_or_else(|| invalid(pid, "Missing map"))?;
        let (width, height) = (map.width, map.height);
        let count = width
            .checked_mul(height)
            .and_then(|n| usize::try_from(n).ok())
            .filter(|n| {
                u64::try_from(*n).is_ok_and(|v| v <= crate::api::maps::MAX_MAP_FILE_SIZE / 6)
            })
            .ok_or_else(|| invalid(pid, "Map exceeds the local map file limit"))?;
        let directory = server.state.maps_directory();
        let id = u16::try_from(here.map_id).map_err(|_| invalid(pid, "Invalid map ID"))?;
        let walls = tokio::task::spawn_blocking(move || files::load(&directory?, id, count))
            .await
            .map_err(|_| conflict(pid, "map_read_failed", "Could not load local terrain"))?;
        let exits = server
            .travel
            .store
            .read(pid)
            .await?
            .exits
            .into_iter()
            .map(|g| g.exit)
            .filter(|p| p.map_id == here.map_id)
            .map(|p| (p.x, p.y))
            .collect();
        Ok(Self {
            id: here.map_id,
            width,
            height,
            walls,
            exits,
        })
    }

    pub(in crate::api::mcp) fn ensure_map(
        &self,
        pid: u32,
        s: &ClientSnapshot,
    ) -> Result<(), ApiError> {
        if s.lifecycle == darpc_model::ClientLifecycle::InGame
            && s.character
                .as_ref()
                .and_then(|c| c.location.as_ref())
                .is_some_and(|m| (m.id, m.width, m.height) == (self.id, self.width, self.height))
        {
            Ok(())
        } else {
            Err(conflict(
                pid,
                "map_changed",
                "The client left the requested map",
            ))
        }
    }

    fn index(&self, t: Destination) -> Option<usize> {
        if !(0..self.width).contains(&t.x) || !(0..self.height).contains(&t.y) {
            return None;
        }
        usize::try_from(t.y * self.width + t.x).ok()
    }

    fn wall(&self, t: Destination) -> Option<bool> {
        *self.walls.as_ref()?.get(self.index(t)?)?
    }

    pub(in crate::api::mcp) fn cell(
        &self,
        s: &ClientSnapshot,
        tile: Destination,
        allow_exits: bool,
    ) -> Cell {
        let static_blocked = self.wall(tile);
        let occupied = tile::occupied(s, tile);
        let exit = self.exits.contains(&(tile.x, tile.y));
        let walkable = match (static_blocked, occupied) {
            _ if exit && !allow_exits => Some(false),
            (Some(true), _) | (_, Some(true)) => Some(false),
            (Some(false), Some(false)) => Some(true),
            _ => None,
        };
        Cell {
            tile,
            static_blocked,
            occupied,
            exit,
            walkable,
        }
    }

    fn report(&self, s: &ClientSnapshot, tiles: &[Destination], allow_exits: bool) -> Report {
        let mut first_blocked = None;
        let mut unknown = Vec::new();
        for &t in tiles.iter().skip(1) {
            let cell = self.cell(s, t, allow_exits);
            match cell.walkable {
                Some(false) if first_blocked.is_none() => first_blocked = Some(cell),
                None => unknown.push(t),
                _ => {}
            }
        }
        let clear = if first_blocked.is_some() {
            Some(false)
        } else if unknown.is_empty() {
            Some(true)
        } else {
            None
        };
        Report {
            clear,
            first_blocked,
            unknown,
        }
    }

    pub(in crate::api::mcp) fn remaining(
        &self,
        pid: u32,
        s: &ClientSnapshot,
        r: &Route,
    ) -> Result<Report, ApiError> {
        let here = position(pid, s)?.tile();
        let i = r.tiles.iter().position(|&t| t == here).ok_or_else(|| {
            conflict(
                pid,
                "route_changed",
                "The character left the supplied route",
            )
        })?;
        Ok(self.report(s, &r.tiles[i..], r.allow_exits))
    }
}

impl Cell {
    pub(in crate::api::mcp) fn walkable(&self) -> Option<bool> {
        self.walkable
    }
}

pub(super) async fn read<T>(
    server: &Server,
    client: &str,
    action: impl FnOnce(u32, &Terrain, &ClientSnapshot) -> Result<T, ApiError> + Send + 'static,
) -> Result<Reading<T>, ApiError>
where
    T: Send + 'static,
{
    let (identity, initial) = snapshot::resolve(&server.state, client)?;
    let pid = identity.pid;
    let grid = Terrain::load(server, pid, &initial).await?;
    let latest = current(&server.state, identity)?;
    grid.ensure_map(pid, &latest)?;
    if latest.world_generation != initial.world_generation {
        return Err(conflict(
            pid,
            "map_changed",
            "Map changed during terrain read",
        ));
    }
    position(pid, &latest)?;
    let observation = ObservationMetadata::from_model(pid, &latest);
    let map_id = grid.id;
    let data = tokio::task::spawn_blocking(move || action(pid, &grid, &latest))
        .await
        .map_err(|_| conflict(pid, "planning_failed", "Terrain query interrupted"))??;
    Ok(Reading {
        observation,
        map_id,
        data,
    })
}

pub(in crate::api::mcp) async fn area(
    server: &Server,
    a: Area,
) -> Result<Reading<Region>, ApiError> {
    read(server, &a.client, move |pid, g, s| {
        let Area {
            x,
            y,
            width,
            height,
            ..
        } = a;
        if !(1..=16).contains(&width)
            || !(1..=16).contains(&height)
            || x < 0
            || y < 0
            || x > g.width - i32::from(width)
            || y > g.height - i32::from(height)
        {
            return Err(invalid(
                pid,
                "Supply an in-bounds rectangle with each side between 1 and 16",
            ));
        }
        let mut tiles = Vec::new();
        for y in y..y + i32::from(height) {
            for x in x..x + i32::from(width) {
                tiles.push(g.cell(s, Destination { x, y }, false));
            }
        }
        Ok(Region {
            width,
            height,
            tiles,
        })
    })
    .await
}

pub(in crate::api::mcp) async fn check(
    server: &Server,
    q: Check,
) -> Result<Reading<Report>, ApiError> {
    read(server, &q.client, move |pid, g, s| {
        q.route.validate(pid, s)?;
        g.remaining(pid, s, &q.route)
    })
    .await
}

pub(in crate::api::mcp) async fn plan(
    server: &Server,
    q: Goal,
    nearest: bool,
) -> Result<Reading<Plan>, ApiError> {
    read(server, &q.client, move |pid, g, s| {
        let target = Destination { x: q.x, y: q.y };
        movement::validate_destination(pid, s, target)?;
        g.search(
            pid,
            s,
            target,
            q.allow_exits,
            if nearest {
                GoalMode::Nearest
            } else {
                GoalMode::Exact
            },
        )
    })
    .await
}

pub(super) enum GoalMode {
    Exact,
    Nearest,
    Range { min: u8, max: u8 },
}

impl Terrain {
    // Breadth-first order breaks equal target distances by the fewest steps.
    pub(super) fn search(
        &self,
        pid: u32,
        s: &ClientSnapshot,
        target: Destination,
        allow_exits: bool,
        mode: GoalMode,
    ) -> Result<Plan, ApiError> {
        let here = position(pid, s)?.tile();
        let walls = self.walls.as_ref().ok_or_else(|| {
            conflict(
                pid,
                "terrain_unavailable",
                "Check the current map file and ia.dat",
            )
        })?;
        let own = s.character.as_ref().and_then(|c| c.id);
        let solids: HashSet<_> = s
            .objects
            .as_deref()
            .ok_or_else(|| conflict(pid, "objects_unavailable", "No current object list"))?
            .iter()
            .filter(|o| {
                o.is_solid()
                    && !matches!(o, darpc_model::WorldObject::Player { id, .. } if Some(*id) == own)
            })
            .map(|o| o.position())
            .collect();
        let mut parents = vec![None; walls.len()];
        let start = self
            .index(here)
            .ok_or_else(|| invalid(pid, "Invalid origin"))?;
        parents[start] = Some(here);
        let mut queue = VecDeque::from([(here, 0usize)]);
        let mut best = None;
        let mut distance = u32::MAX;
        while let Some((p, steps)) = queue.pop_front() {
            let d = movement::tile_distance(p.x, p.y, target.x, target.y);
            let candidate = match mode {
                GoalMode::Exact => d == 0,
                GoalMode::Nearest => d < distance,
                GoalMode::Range { min, max } => (u32::from(min)..=u32::from(max)).contains(&d),
            };
            if candidate
                && self.wall(p) == Some(false)
                && (allow_exits || !self.exits.contains(&(p.x, p.y)))
                && !solids.contains(&(p.x, p.y))
            {
                best = Some(p);
                distance = d;
                if d == 0 || !matches!(mode, GoalMode::Nearest) {
                    break;
                }
            }
            if steps + 1 >= MAX_WALK_ROUTE_TILES {
                continue;
            }
            for (dx, dy) in [(0, -1), (1, 0), (0, 1), (-1, 0)] {
                let next = Destination {
                    x: p.x + dx,
                    y: p.y + dy,
                };
                let Some(i) = self.index(next) else { continue };
                let key = (next.x, next.y);
                if parents[i].is_some()
                    || walls[i] != Some(false)
                    || solids.contains(&key)
                    || (!allow_exits && self.exits.contains(&key))
                {
                    continue;
                }
                parents[i] = Some(p);
                queue.push_back((next, steps + 1));
            }
        }
        let destination = best.ok_or_else(|| {
            conflict(
                pid,
                "no_walk_route",
                "No route within 255 steps using known terrain and the selected exit policy",
            )
        })?;
        let mut tiles = vec![destination];
        let mut p = destination;
        while p != here {
            p = self
                .index(p)
                .and_then(|i| parents[i])
                .ok_or_else(|| invalid(pid, "Incomplete route"))?;
            tiles.push(p);
        }
        tiles.reverse();
        Ok(Plan {
            destination,
            distance_to_target: distance,
            steps: tiles.len() - 1,
            report: self.report(s, &tiles, allow_exits),
            tiles,
        })
    }
}
