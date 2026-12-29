# Model Context Protocol

Start the daemon in Windows with a matching set of locally built binaries.
The optional Model Context Protocol (MCP) interface lets an agent read game
state and control a selected client through the same daemon as REST and live
events.

```powershell
.\darpcd.exe --mcp
```

Configure a native Streamable HTTP client on the same machine to connect to
`http://127.0.0.1:2626/mcp`. If you use `--port`, update the URL too. In a
virtual machine, loopback is local to the guest. A client on the host cannot
use that address to reach the guest.

The endpoint is disabled by default. With `--mcp`, the daemon requires
`127.0.0.1`. It checks the Host header, rejects requests carrying an Origin
header, and limits each MCP request body to 64 KiB. The listener has no
authentication or TLS. Only enable MCP on a trusted system. Any local program
that can reach the endpoint can call its tools. Review actions before granting
permission and treat names, dialog text, and other game content as untrusted
data. Read-only annotations help a client present tools and do not enforce
permissions.

## Select a client

1. Call `list_clients` with `{}`. Identify the intended process by its PID.
2. If its status is `not_loaded`, call `attach_client` with a string such as
   `{"client":"42"}`. The PID in this example is illustrative. The daemon uses
   its configured loader and the same validation as the REST load route.
3. Wait for `list_clients` to show `connected`. Loading can finish before the
   first usable snapshot arrives. Retry a read when a new snapshot is available.
4. Call `get_character` with the same selector. A unique in-game character
   name also works while the snapshot is current.

For automatic loading, start with `--mcp --auto-load`. This applies the
[automatic loading policy](rpcd.md) to all eligible discovered clients.
Closing the MCP connection leaves the daemon running. Calling `detach_client`
unloads the DLL for the selected client and affects all consumers.

## Tools

All tools except `list_clients` require the `client` string. Use `tools/list`
for the current input schemas. Replies include JSON in `structuredContent`.
Observation fields match the corresponding [web API](web-api.md) models.

| Tool | Result or additional arguments |
| --- | --- |
| `list_clients` | Tracked clients, identity and connection state |
| `attach_client`, `detach_client` | Load or unload the configured DLL |
| `get_character` | [Status](status.md), map, position and route |
| `get_inventory`, `get_equipment` | [Inventory](inventory.md) or [equipment](equipment.md) |
| `get_skills`, `get_spells`, `get_active_effects` | [Skills](skills.md), [spells](spells.md) or [effects](effects.md) |
| `get_nearby_objects`, `get_dialog` | [Visible objects](world.md) or the [NPC dialog](dialogs.md) |
| `turn` | `direction` is `north`, `east`, `south` or `west`. Turning can interrupt a walk. |
| `walk_to` | Integer `x` and `y` use zero-based tiles within the current map. |
| `stop_walking` | Cancel the route. An already accepted step can still finish. |
| `get_command_status` | Numeric `command_id` for the same DLL instance |

An `accepted` command is pending. Query its ID and check that `instance_id`
still matches. An `executed` walk command starts a route. Confirm arrival
through `get_character` or [movement events](movement.md). Failed, cancelled,
and timed-out commands set `isError` and retain their command status. A lost
response does not tell you whether the command ran. Check state before
submitting another action.

## Windows smoke test

Run the [controlled tests](development.md) with the game closed first. Then
use a supported client you own, with other controllers disconnected. Keep
automatic loading off to limit the test to one PID. Check discovery, attach,
and character status. Compare the position with the REST status route.
Disconnect the MCP host, reconnect, and confirm the same instance is still
connected. In a safe location, try one turn and verify the direction. Check
that detaching leaves the game responsive. Keep observations and private
character data out of logs and test fixtures.
