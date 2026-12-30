//! Keep old direct calls working without advertising duplicate tools or conditions.

use super::Server;
use rmcp::{
    ErrorData, ServerHandler,
    handler::server::tool::ToolCallContext,
    model::{CallToolRequestParams, CallToolResponse, CallToolResult, Tool},
    service::{RequestContext, RoleServer},
    tool_handler,
};

fn renamed_tool(name: &str) -> Option<&'static str> {
    Some(match name {
        "interact" => "talk_to_npc",
        "dismiss_dialog" => "dismiss_message_dialog",
        "select_field_map" => "select_field_map_destination",
        "look_at" => "look_at_tile",
        "get_eligible_items" => "get_eligible_inventory_items",
        "capture_frame" => "take_screenshot",
        "respond_dialog" => "respond_to_dialog",
        "respond_group_invite" => "respond_to_group_invite",
        "respond_exchange" => "respond_to_exchange",
        _ => return None,
    })
}

const WAITS: &[(&str, &str)] = &[
    ("player_visible", "player_in_view"),
    ("player_inspected", "player_profile_available"),
    ("pickup_failed", "pickup_carry_limit_reached"),
    ("emoted", "emote_requested"),
];

fn normalize_wait(request: &mut CallToolRequestParams) -> Option<&'static str> {
    if request.name != "wait_for" {
        return None;
    }
    let condition = request.arguments.as_mut()?.get_mut("condition")?;
    let requested = condition.as_str()?;
    let &(old, new) = WAITS.iter().find(|(old, _)| *old == requested)?;
    *condition = new.into();
    Some(old)
}

#[tool_handler]
impl ServerHandler for Server {
    fn get_tool(&self, name: &str) -> Option<Tool> {
        Self::tool_router()
            .get(renamed_tool(name).unwrap_or(name))
            .cloned()
    }

    async fn call_tool(
        &self,
        mut request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        if let Some(name) = renamed_tool(&request.name) {
            request.name = name.into();
        }
        let legacy = normalize_wait(&mut request);
        let call = ToolCallContext::new(self, request, context);
        let mut response = Self::tool_router().call(call).await?;
        // Legacy waits echo the original tag in both the JSON and text representations.
        if let Some(tag) = legacy
            && let CallToolResponse::Complete(result) = &mut response
            && result.is_error != Some(true)
            && let Some(mut value) = result.structured_content.take()
        {
            value["condition"] = tag.into();
            *result = CallToolResult::structured(value);
        }
        Ok(response)
    }
}
