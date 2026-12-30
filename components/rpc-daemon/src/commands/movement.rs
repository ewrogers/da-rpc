use super::*;
use rmcp::schemars;

#[derive(
    Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ActionDirection {
    North,
    East,
    South,
    West,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct TurnOptions {
    direction: ActionDirection,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct WalkDirectionOptions {
    pub(crate) direction: ActionDirection,
}

#[derive(
    Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema, schemars::JsonSchema,
)]
#[serde(deny_unknown_fields)]
#[schemars(inline)]
pub(crate) struct Destination {
    #[schemars(range(min = 0))]
    pub(crate) x: i32,
    #[schemars(range(min = 0))]
    pub(crate) y: i32,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct WalkDestinationOptions {
    pub(crate) destination: Destination,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RouteOptions {
    pub(crate) map_id: u32,
    pub(crate) tiles: Vec<Destination>,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct WalkRouteOptions {
    pub(crate) route: RouteOptions,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(untagged)]
pub(crate) enum WalkOptions {
    Direction(WalkDirectionOptions),
    Destination(WalkDestinationOptions),
    Route(WalkRouteOptions),
}

#[utoipa::path(
    post,
    path = "/clients/{client}/turn",
    params(("client" = String, Path, description = "Process ID or current in-game character name")),
    request_body = TurnOptions,
    responses(
        (status = 200, description = "The turn command completed", body = CommandStatus),
        (status = 202, description = "The turn command was accepted and remains pending", body = CommandStatus),
        (status = 400, description = "The direction was invalid", body = crate::api::ErrorState),
        (status = 404, description = "The client was not found", body = crate::api::ErrorState),
        (status = 409, description = "The client is not currently in game", body = crate::api::ErrorState),
        (status = 429, description = "A bounded command queue is full", body = crate::api::ErrorState),
        (status = 503, description = "The client command path is unavailable", body = crate::api::ErrorState),
        (status = 504, description = "The daemon command route timed out", body = crate::api::ErrorState)
    )
)]
pub(crate) async fn turn(
    State(state): State<ApiState>,
    Path(identifier): Path<String>,
    request: Result<Json<TurnOptions>, JsonRejection>,
) -> Result<(StatusCode, Json<CommandStatus>), ApiError> {
    let Json(request) = action_request(request)?;
    face(&state, &identifier, request.direction)
        .await
        .map(action_response)
}

pub(crate) async fn face(
    state: &ApiState,
    identifier: &str,
    direction: ActionDirection,
) -> Result<CommandStatus, ApiError> {
    let (_, identity, _) = action_client(state, identifier)?;
    face_for(state, identity, direction).await
}

pub(crate) async fn face_for(
    state: &ApiState,
    identity: ClientIdentity,
    direction: ActionDirection,
) -> Result<CommandStatus, ApiError> {
    execute_action(
        state,
        identity.pid,
        identity,
        ProtocolKind::Turn(direction.into()),
    )
    .await
}

#[utoipa::path(
    post,
    path = "/clients/{client}/walk",
    params(("client" = String, Path, description = "Process ID or current in-game character name")),
    request_body = WalkOptions,
    responses(
        (status = 200, description = "The walk command completed; a valid unreachable tile reports failure `no_path`", body = CommandStatus),
        (status = 202, description = "The walk command was accepted and remains pending", body = CommandStatus),
        (status = 400, description = "The direction, body shape, or zero-based destination was invalid", body = crate::api::ErrorState),
        (status = 404, description = "The client was not found", body = crate::api::ErrorState),
        (status = 409, description = "The client is not in game or its map is unavailable", body = crate::api::ErrorState),
        (status = 429, description = "A bounded command queue is full", body = crate::api::ErrorState),
        (status = 503, description = "The client command path is unavailable", body = crate::api::ErrorState),
        (status = 504, description = "The daemon command route timed out", body = crate::api::ErrorState)
    )
)]
pub(crate) async fn walk(
    State(state): State<ApiState>,
    Path(identifier): Path<String>,
    request: Result<Json<WalkOptions>, JsonRejection>,
) -> Result<(StatusCode, Json<CommandStatus>), ApiError> {
    let Json(request) = action_request(request)?;
    start_walk(&state, &identifier, request)
        .await
        .map(action_response)
}

pub(crate) async fn start_walk(
    state: &ApiState,
    identifier: &str,
    request: WalkOptions,
) -> Result<CommandStatus, ApiError> {
    let (_, identity, snapshot) = action_client(state, identifier)?;
    start_walk_for(state, identity, &snapshot, request).await
}

pub(crate) async fn start_walk_for(
    state: &ApiState,
    identity: ClientIdentity,
    snapshot: &GameSnapshot,
    request: WalkOptions,
) -> Result<CommandStatus, ApiError> {
    let pid = identity.pid;
    let target = match request {
        WalkOptions::Direction(options) => WalkTarget::Direction(options.direction.into()),
        WalkOptions::Destination(options) => {
            validate_destination(pid, snapshot, options.destination)?;
            WalkTarget::Destination {
                x: options.destination.x,
                y: options.destination.y,
            }
        }
        WalkOptions::Route(options) => {
            let tiles = validate_route(pid, snapshot, &options.route)?;
            WalkTarget::Route(
                WalkRoute::new(options.route.map_id, &tiles)
                    .expect("validated route fits the protocol bound"),
            )
        }
    };
    execute_action(state, pid, identity, ProtocolKind::Walk(target)).await
}

#[utoipa::path(
    delete,
    path = "/clients/{client}/walk",
    params(("client" = String, Path, description = "Process ID or current in-game character name")),
    responses(
        (status = 200, description = "Walking was cancelled", body = CommandStatus),
        (status = 202, description = "The cancellation was accepted and remains pending", body = CommandStatus),
        (status = 404, description = "The client was not found", body = crate::api::ErrorState),
        (status = 409, description = "The client is not in game", body = crate::api::ErrorState),
        (status = 429, description = "A bounded command queue is full", body = crate::api::ErrorState),
        (status = 503, description = "The client command path is unavailable", body = crate::api::ErrorState),
        (status = 504, description = "The daemon command route timed out", body = crate::api::ErrorState)
    )
)]
pub(crate) async fn cancel_walk(
    State(state): State<ApiState>,
    Path(identifier): Path<String>,
) -> Result<(StatusCode, Json<CommandStatus>), ApiError> {
    stop_walk(&state, &identifier).await.map(action_response)
}

pub(crate) async fn stop_walk(
    state: &ApiState,
    identifier: &str,
) -> Result<CommandStatus, ApiError> {
    let (_, identity, _) = action_client(state, identifier)?;
    stop_walk_for(state, identity).await
}

pub(crate) async fn stop_walk_for(
    state: &ApiState,
    identity: ClientIdentity,
) -> Result<CommandStatus, ApiError> {
    execute_action(
        state,
        identity.pid,
        identity,
        ProtocolKind::Walk(WalkTarget::Cancel),
    )
    .await
}

pub(crate) fn validate_route(
    pid: u32,
    snapshot: &GameSnapshot,
    route: &RouteOptions,
) -> Result<Vec<RouteTile>, ApiError> {
    let tiles = validate_tile_list(
        pid,
        snapshot,
        route.map_id,
        &route.tiles,
        MAX_WALK_ROUTE_TILES,
        false,
    )?;
    let location = snapshot
        .character
        .as_ref()
        .and_then(|character| character.location.as_ref())
        .expect("tile-list validation established a current location");
    let current = location.x.zip(location.y).ok_or_else(|| {
        ApiError::new(
            StatusCode::CONFLICT,
            "position_unavailable",
            "the client's current position is unavailable",
            Some(pid),
        )
    })?;
    if route.tiles.first().map(|tile| (tile.x, tile.y)) != Some(current) {
        return Err(invalid_route(
            pid,
            "the first route tile must equal the client's current position",
        ));
    }
    for edge in route.tiles.windows(2) {
        let dx = (edge[1].x - edge[0].x).unsigned_abs();
        let dy = (edge[1].y - edge[0].y).unsigned_abs();
        if dx + dy != 1 {
            return Err(invalid_route(
                pid,
                "each route edge must move exactly one cardinal tile",
            ));
        }
    }
    for (index, tile) in route.tiles.iter().enumerate() {
        if route.tiles[..index].contains(tile) {
            return Err(invalid_route(pid, "route tiles must not repeat"));
        }
    }
    Ok(tiles)
}

fn validate_tile_list(
    pid: u32,
    snapshot: &GameSnapshot,
    map_id: u32,
    tiles: &[Destination],
    max: usize,
    allow_empty: bool,
) -> Result<Vec<RouteTile>, ApiError> {
    let location = snapshot
        .character
        .as_ref()
        .and_then(|character| character.location.as_ref())
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::CONFLICT,
                "map_unavailable",
                "the client's current map is unavailable",
                Some(pid),
            )
        })?;
    if location.id != map_id {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "map_mismatch",
            format!("the client is on map {}, not map {map_id}", location.id),
            Some(pid),
        ));
    }
    if (!allow_empty && tiles.is_empty()) || tiles.len() > max {
        return Err(invalid_route(
            pid,
            format!(
                "tile count must be from {} through {max}",
                usize::from(!allow_empty)
            ),
        ));
    }
    tiles
        .iter()
        .map(|tile| {
            validate_destination(pid, snapshot, *tile)?;
            Ok(RouteTile {
                x: u16::try_from(tile.x).map_err(|_| invalid_route(pid, "tile x is too large"))?,
                y: u16::try_from(tile.y).map_err(|_| invalid_route(pid, "tile y is too large"))?,
            })
        })
        .collect()
}

fn invalid_route(pid: u32, message: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, "invalid_route", message, Some(pid))
}

pub(crate) const fn tile_distance(left_x: i32, left_y: i32, right_x: i32, right_y: i32) -> u32 {
    left_x
        .abs_diff(right_x)
        .saturating_add(left_y.abs_diff(right_y))
}

pub(crate) fn validate_destination(
    pid: u32,
    snapshot: &GameSnapshot,
    destination: Destination,
) -> Result<(), ApiError> {
    let location = snapshot
        .character
        .as_ref()
        .and_then(|character| character.location.as_ref())
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::CONFLICT,
                "map_unavailable",
                "the client's current map is unavailable",
                Some(pid),
            )
        })?;
    if destination.x < 0
        || destination.y < 0
        || destination.x >= location.width
        || destination.y >= location.height
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_destination",
            format!(
                "destination must satisfy 0 <= x < {} and 0 <= y < {}",
                location.width, location.height
            ),
            Some(pid),
        ));
    }
    Ok(())
}

impl From<ActionDirection> for ModelDirection {
    fn from(direction: ActionDirection) -> Self {
        match direction {
            ActionDirection::North => Self::North,
            ActionDirection::East => Self::East,
            ActionDirection::South => Self::South,
            ActionDirection::West => Self::West,
        }
    }
}
