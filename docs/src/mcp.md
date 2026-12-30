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
| [`take_screenshot`](#capture-a-frame) | 640 by 480 PNG with optional software cursor |
| [`get_snapshot`](#read-a-combined-snapshot) | Your character, map, route, effects and UI at one revision |
| [`wait_for`](#wait-for-a-condition) | Wait for a condition with an optional deadline in milliseconds |
| `get_character` | [Status](status.md), map, position and route |
| `get_inventory`, `get_equipment` | [Inventory](inventory.md) or [equipment](equipment.md) |
| [`get_slot_layout`](#organize-slots) | Occupied and empty inventory, skill or spell slots |
| [`swap_items`, `swap_skills`, `swap_spells`](#organize-slots) | Swap two entries in a panel or move one to an empty slot |
| [`find_ground_items`, `get_inventory_capacity`](#collect-ground-items) | Find visible drops and read slot and weight usage |
| [`check_pickup`, `collect_ground_item`](#collect-ground-items) | Inspect a drop or approach it and attempt one pickup |
| [`use_item`, `unequip`, `pickup_item`](#use-and-pick-up-items) | Use or equip an inventory item, remove gear, or pick up an item at a tile |
| [`open_merchant_service`](#open-a-merchant-service) | Choose a service by name on the open NPC menu |
| [`get_shop_items`, `get_bank_items`](#browse-a-shop-or-bank) | Filter and page through the open Buy or Withdraw Item list |
| [`get_bank_prompt`](#deposit-or-withdraw-gold) | Read a banker's amount prompt, input limit and carried gold |
| [`deposit_gold`, `withdraw_gold`](#deposit-or-withdraw-gold) | Submit one explicit gold amount on the corresponding bank prompt |
| [`get_eligible_inventory_items`](#find-eligible-inventory-items) | List the inventory items offered on Sell, Fix Item or Deposit Item |
| [`buy_item`](#buy-an-item) | Select one reviewed shop row with an optional total price limit |
| [`request_item_quote`](#review-a-sale-or-repair) | Select a listed inventory item by name or slot on Sell or Fix Item |
| [`get_sell_quote`](#review-a-sale-or-repair), [`get_repair_quote`](#check-a-repair-quote) | Read the offer or repair cost without answering |
| [`respond_to_quote`](#answer-a-quote) | Accept or decline a reviewed sale or repair, optionally enforcing a price limit |
| [`deposit_item`, `withdraw_item`](#bank-sell-and-repair-items) | Ask a nearby banker to store or return a named item |
| [`sell_item`, `repair_item`](#bank-sell-and-repair-items) | Ask an NPC to buy an item or repair gear |
| [`drop_item`, `drop_gold`](#drop-or-give-items-and-gold) | Drop one stack quantity or a gold amount at an explicit tile |
| [`give_item`, `give_gold`](#drop-or-give-items-and-gold) | Give an item or gold to a visible player, monster or NPC |
| `get_skills`, `get_spells`, `get_active_effects` | [Skills](skills.md), [spells](spells.md) or [effects](effects.md) |
| [`get_progression`, `get_ability_progress`](#track-character-progress) | Read character progression and learned levels |
| [`start_session`, `get_session_stats`](#track-character-progress) | Measure gains and hourly rates from a character baseline |
| [`get_ready_abilities`, `find_targets`, `check_spell_target`, `get_cast_status`](#check-abilities-and-targets) | Inspect cooldowns, visible actors, spell arguments and casting progress |
| [`use_skill`, `cast_spell`](#use-skills-and-cast-spells) | Activate a learned ability by name or slot |
| [`get_messages`](#read-game-messages) | Recent system feedback or selected chat channels |
| [`send_message`](#send-a-game-message) | Send one nearby, shouted, guild, group or whispered message |
| [`emote`](#perform-an-emote) | Perform one client emote by name or numeric code |
| [`get_online_players`](#find-and-inspect-players) | The server's Who list with optional player, class, state and guildmate filters |
| [`inspect_player`](#find-and-inspect-players) | Refresh one nearby player's profile, gear and legend |
| [`get_legend`](#read-your-legend) | Request your character's own legend marks |
| [`open_bulletin`, `get_bulletin`](#browse-boards-and-mail) | Open server sections or a world board and read the current view |
| [`navigate_bulletin`, `close_bulletin`](#browse-boards-and-mail) | Navigate a board or mailbox and close the current session by revision |
| [`get_group`](#manage-a-group) | Current roster, leader markers, settings and pending invitations |
| [`set_group_open`](#allow-or-refuse-invitations) | Allow or refuse group invitations while solo |
| [`invite_to_group`, `respond_to_group_invite`, `leave_group`](#manage-a-group) | Invite one player, answer a pending invitation or leave a group |
| [`get_exchange`](#trade-with-a-player) | Read the partner, both offers and acceptance flags |
| [`start_exchange`, `add_to_exchange`, `respond_to_exchange`](#trade-with-a-player) | Offer an item or gold to another player, accept a reviewed exchange or cancel |
| [`get_map_area`](#preview-a-walk) | Read static collision, occupancy and saved exits for a rectangle on the current map |
| [`plan_walk`, `find_nearest_walkable_tile`](#preview-a-walk) | Preview a route to a tile or its closest reachable alternative |
| [`check_walk_route`](#preview-a-walk) | Check an exact walk for blockers and unknown steps without moving |
| [`get_tile_info`](#check-a-tile) | Observed objects, occupancy, waypoints and confirmed gateways on one tile |
| [`look_at_tile`](#inspect-a-tile) | Server description of the tile ahead or at specific coordinates |
| [`get_facing_object`, `check_attack_position`](#position-for-a-basic-attack) | Inspect the tile ahead and melee positioning |
| [`move_to_attack_position`, `assail`](#position-for-a-basic-attack) | Approach and face an actor or submit a single basic attack |
| [`get_object`, `find_lowest_health_object`](#observe-combat) | Inspect one visible object or find the lowest observed health percentage within range |
| [`get_combat_events`, `get_group_health`](#observe-combat) | Read recent damage meters, animations and visual effects or check other group members |
| [`get_nearby_objects`](#read-nearby-objects) | Visible players, monsters, mundanes and items, with optional filters and profile detail |
| [`talk_to_npc`, `get_dialog`, `respond_to_dialog`](#talk-to-an-npc) | Start a conversation, read the current NPC page, and answer it |
| [`get_message_dialogs`, `dismiss_message_dialog`](#read-and-dismiss-message-popups) | Read message popups and dismiss one by revision and ID |
| `turn` | `direction` is `north`, `east`, `south` or `west`. Turning can interrupt a walk. |
| [`walk_step`](#move-and-face-an-object) | One cardinal step in the supplied `direction` |
| [`find_nearest_object`](#find-and-follow-an-object) | Closest visible match by type, name and maximum distance |
| [`plan_walk_to_object`](#find-and-follow-an-object) | Preview a path into range of a visible object |
| [`plan_patrol`, `start_patrol`](#patrol-a-single-map) | Preview or start an ordered route through tiles and saved waypoints |
| [`get_patrol_status`, `pause_patrol`](#patrol-a-single-map) | Inspect, pause or resume a patrol |
| [`follow_object`, `get_follow_status`](#find-and-follow-an-object) | Maintain a distance on one map and inspect the session |
| [`walk_to_object`, `face_object`](#move-and-face-an-object) | Approach or face a visible object by ID |
| [`record_route`, `save_route`](#record-and-save-a-route) | Record observed steps or save an explicit path under a local name |
| [`get_routes`, `delete_route`](#record-and-save-a-route) | List, inspect or remove saved walking routes |
| [`walk_route`](#walk-an-exact-route) | Follow an ordered sequence of tiles on one map |
| [`get_reachable_maps`, `delete_map_exit`](#review-saved-routes) | List connected destinations or remove one reviewed gateway direction |
| [`record_map_exit`, `get_map_exits`](#record-a-gateway) | Test one adjacent crossing, confirm a permanent gateway or list saved exits |
| [`save_waypoint`, `get_waypoints`, `delete_waypoint`](#save-a-waypoint) | Save the current tile, find saved tiles or delete one by name |
| [`plan_travel`, `travel_to`](#travel-between-maps) | Preview or follow a route to a waypoint or a map and optional tile |
| [`get_travel_status`](#check-trip-progress) | Read the active leg, remaining crossings, doorway wait or trip result |
| [`select_field_map_destination`](#choose-a-field-map-destination) | Choose a destination on the active field map |
| `walk_to` | Integer `x` and `y` use zero-based tiles within the current map. |
| `stop_walking` | Cancel patrols, following, an active trip or probe and the current route. An accepted step can still finish. |
| `get_command_status` | Numeric `command_id` for the same DLL instance |

An `accepted` command is pending. Query its ID and check that `instance_id`
still matches. An `executed` walk command starts a route. Confirm arrival
through `wait_for` with `arrived`, `get_character` or [movement events](movement.md).
Failed, cancelled, and timed-out commands set `isError` and retain their
command status. A lost response does not tell you whether the command ran.
Check state before submitting another action.

## Updated tool and wait names

Use the names in `tools/list` for new calls. Older clients can still send
the previous names. Both spellings use the same handlers and validation.
A successful wait returns the spelling the caller supplied in `condition`.
Update any host allowlists when switching names.

| Previous tool | Current tool |
| --- | --- |
| `interact` | `talk_to_npc` |
| `dismiss_dialog` | `dismiss_message_dialog` |
| `select_field_map` | `select_field_map_destination` |
| `look_at` | `look_at_tile` |
| `get_eligible_items` | `get_eligible_inventory_items` |
| `capture_frame` | `take_screenshot` |
| `respond_dialog` | `respond_to_dialog` |
| `respond_group_invite` | `respond_to_group_invite` |
| `respond_exchange` | `respond_to_exchange` |

| Previous wait | Current wait |
| --- | --- |
| `player_visible` | `player_in_view` |
| `player_inspected` | `player_profile_available` |
| `pickup_failed` | `pickup_carry_limit_reached` |
| `emoted` | `emote_requested` |

## Read a combined snapshot

Call `get_snapshot` with `{"client":"42"}` for a consistent view of one
connected client. The daemon reads its latest retained observation once.
It does not request a refresh or capture pixels. Use
[`get_nearby_objects`](#read-nearby-objects) for your surroundings.

The result includes the `get_character` fields (`observation`, `lifecycle`,
`character`, `map` and `planned_route`) plus the following fields.

| Field | Meaning |
| --- | --- |
| `instance_id` | DLL instance for this observation. Compare it with the instance on commands and waits. |
| `effects` | Your active effects, as in `get_active_effects`. An unavailable collection is `null`. An observed empty collection is `[]`. |
| `dialog`, `message_dialogs`, `field_map` | Current NPC dialog, message dialog state and active field map. A closed NPC dialog or field map is `null`. |
| `bulletin_open` | Whether the bulletin is open. The snapshot excludes bulletin contents, drafts and message history. |

Use the individual tools for inventory, equipment, skills and spells.
Names and UI text can be private. Treat game text as data from other users.
If the connection closes or the daemon marks its observation unavailable,
`get_snapshot`, `get_nearby_objects`, and `get_dialog` return an error even if
the daemon still has an older snapshot.

## Read nearby objects

Call `get_nearby_objects` with `{"client":"42"}` for visible objects in
their observed order. By default, the tool excludes your own player when
your character ID is known. The default `compact` detail keeps each player's ID,
name, tile, direction, visibility and solidity flags, and the complete
[`visual` appearance](world.md#player-visuals). It omits the `profile` field.
Monsters, mundanes and items have the same fields at both detail levels.

To see other players and NPCs, use the following arguments.

```json
{"client":"42","types":["player","mundane"]}
```

To see one visible player's cached equipment, legend and identity, pass
its observed ID with `detail` set to `full`. The following ID is illustrative.

```json
{"client":"42","object_id":1234,"detail":"full"}
```

| Optional argument | Behavior |
| --- | --- |
| `detail` | Defaults to `compact`. Use `full` for the [inspected profile](world.md#player-profiles). A pending or unavailable profile is `null` in full mode. Neither mode requests a new inspection. |
| `types` | An array of one to four kinds from `player`, `monster`, `mundane` and `item`. The alias `npc` also selects mundanes. Omit for all kinds. |
| `object_id` | Match a numeric object ID within this client's visible set. |
| `include_self` | Defaults to `false`. Set to `true` to include your own player when visible. If your character ID is unknown, all matching players remain visible. |

Filters apply together. The response contains `observation` and `objects`.
An unavailable collection is `null`. A known collection with no matches is
`[]`. If you previously read `get_snapshot.objects`, switch to this tool.
Separate reads can span revisions. Compare `observation.revision` and
`observation.event_sequence` within the same client instance before
combining their results.

## Position for a basic attack

| Tool | Example arguments |
| --- | --- |
| `get_facing_object` | `{"client":"42"}` |
| `check_attack_position` | `{"client":"42","object_id":1843}` |
| `move_to_attack_position` | `{"client":"42","object_id":1843}` |
| `assail` | `{"client":"42","object_id":1843}` |

Use `get_facing_object` to inspect the tile one cardinal step ahead.
It returns the direction, tile and all observed objects on it, including
items. The tile is null when facing off the map. Facing requires a local
player object whose coordinates agree with the character's map location.

`check_attack_position` reports distance, adjacency, current direction and
the direction toward a visible player or monster. A missing direction is
unknown. The `attackable` flag requires the intended actor directly ahead
with no other player or creature sharing that tile. Ground items are ignored.
This checks geometry only. Server rules, timing and other restrictions can
still prevent a hit.

`move_to_attack_position` reserves the client's travel slot and plans a route
to a cardinal neighbor on the current map. Route planning needs local terrain
and avoids saved exits. Already adjacent characters can turn in place. The
daemon verifies each step against a fresh snapshot, stops if the target
moves or changes, and checks facing after at most one turn. The call returns
the final position check and never attacks. It times out after 30 seconds.
Use `stop_walking` to cancel. A failed approach can leave the character partway
along the route.

`assail` submits one [basic attack](skills.md#basic-attack-assail) in the
current direction. Omit `object_id` for an unguarded attack. With an ID, the
daemon requires a clear position check, then checks the character, target
and facing again in a fresh snapshot before submitting. The native attack
carries no target ID. An actor can still move between validation and execution.
An accepted command may still be queued. Confirm its `command_id` with
`attack_submitted` before considering another action. Execution confirms local
submission only. A later health change cannot identify who caused it.

## Observe combat

Use `get_object` with a visible ID from `get_nearby_objects`. The result
includes `observation`, `object`, cardinal tile `distance` and `health`.
The object defaults to compact detail. Set `detail` to `full` for a cached
player profile. An absent ID returns a null object. If the client has no
object list, the tool returns `objects_unavailable`.

```json
{"client":"42","object_id":1843}
```

A null `health` means the daemon has no meter reading for this actor.
A recorded zero is a known value. The server supplies **remaining health
as a percentage** when a damage meter appears. This does not measure the
amount of damage or identify the attacker. Healing can leave an old meter
unchanged. Use `get_character` for your own current vitals.

The `health` object contains `health_percent` (0 through 100),
`observed_at_unix_ms` (daemon wall time in milliseconds since the Unix
epoch), the client's `tick_ms` and the original `event_sequence`.
These identify the reading even if the enclosing observation is newer.
The daemon clears readings when actors leave view or are replaced, and
when a replacement snapshot skips events that could have reused an ID.
Changing maps or characters, disconnecting or restarting the daemon
resets the observations. No tool requests a meter from the server.

Use `find_lowest_health_object` to rank visible players and monsters by
their last known percentages. It excludes self, items, mundanes and actors
without a reading. Ties prefer the nearer tile, then the lower ID. The
response has the same shape as `get_object`. No eligible match returns
a null object. Omit `types` for both kinds or `max_distance` for the full
visible area. Distance is inclusive.

```json
{"client":"42","types":["monster"],"max_distance":5}
```

Use `get_group_health` with just `client` to read the other roster members
in group order. Each entry contains a name, object ID, distance and health.
Players who cannot be uniquely matched by name in the visible set retain
their roster entry with null readings. An unavailable roster returns
`members: null`, while a known solo roster returns an empty array.

Use `get_combat_events` to read up to 100 events from the last 256 retained
for this client, newest first. The default limit is 20. Both filters are
optional and apply before the limit. The object ID selects the target.
History can include actors that have since left view.

```json
{"client":"42","object_id":1843,"kind":"damage","limit":5}
```

| Kind | Additional fields |
| --- | --- |
| `damage` | Remaining `health_percent` |
| `animation` | Body `animation` number and `initial_duration_ms`, the initial timer value |
| `effect` | Visual `effect` number, optional `source_id` and optional fallback `frame_interval_ms` |

Animations and effects can occur outside combat. An effect on an object
does not establish that a status effect is active. For a future event,
use `wait_for`. For example, to wait for a group member below 40 percent,
use the following arguments.

```json
{"client":"42","condition":"group_member_health_below","threshold":40,"timeout_ms":10000}
```

## Find and inspect players

`get_online_players` requests the [Who list](online.md) through the chosen
client without opening the Who panel. Omit filters for the full response.
The following example finds guildmates looking for a group.

```json
{"client":"42","classes":["priest","wizard"],"states":["need_group"],"guild_only":true}
```

Each nonempty list matches any of its entries. All supplied filters must
match. Use `name` for a full name match ignoring ASCII case, up to 24 bytes.
`guild_only` defaults to false and uses the selected character's guildmate
markers. The returned `players` keep server order. Filtering leaves the
original `world_count` and `country_count` intact. An online player can
be outside your view.

Use `wait_for` with `player_online` or `player_offline` to check presence
on this client's Who list. Both can match on the first reply. Absence
from this list cannot confirm a logout across the entire game world.
A failed, incomplete, or ambiguous reply returns an error.

To wait for a state change, start `player_status_changed` before the
change. The first entry establishes the baseline. If the player disappears,
the next entry establishes a new baseline. Both `player_online` and
`player_status_changed` accept an optional [Who state](online.md).

```json
{"client":"42","condition":"player_status_changed","name":"Eidolon","state":"need_group","timeout_ms":30000}
```

Pending Who waits on the same client share a request, then check again
two seconds after each reply. A new wait can join an in-flight request
or wait for the next poll. The client can reuse a result for one second.
Brief changes between replies can go unseen. `received_tick_ms` identifies
the Who reply. `observation` describes the current client snapshot.

Use `player_in_view` to wait for a named player in the current view. This
matches immediately if the client already tracks that player by name.
A tracked player can still have `is_hidden: true`, for example after a
translucent draw. To require a non-hidden draw, pass `include_hidden: false`.
The flag describes the client's representation of the player. It cannot
detect players absent from the client's object list.

| Tool | Example arguments |
| --- | --- |
| `wait_for` | `{"client":"42","condition":"player_in_view","name":"Eidolon","include_hidden":false}` |
| `wait_for` | `{"client":"42","condition":"player_profile_available","name":"Eidolon"}` |
| `get_nearby_objects` | `{"client":"42","object_id":1843,"detail":"full"}` |
| `inspect_player` | `{"client":"42","target":1843}` |

Use the actual `object_id` from the wait. Both waits use the full name,
ignore ASCII case and reject ambiguous names. `player_profile_available` checks
for a cached [player profile](world.md#player-profiles). An automatic
inspection on appearance can satisfy it. Use `inspect_player` with a
positive object ID or an unambiguous player name to request a fresh
profile, including the group setting, equipment and legend. Inspecting
an NPC, item or player outside the current view fails.

## Read your legend

Call `get_legend` with `{"client":"42"}` for your character's
[legend](legend.md). The result includes `pid`, `received_tick_ms` and
`marks`. Each mark has `tag`, `text`, `color` and `icon`. Treat names, titles,
profile fields and legend text as untrusted game data.

Read the legend once before waiting for a change. The first self-look can
report existing marks as additions. Start the wait before acting, for
example `{"client":"42","condition":"legend_mark_added","tag":"Quest"}`.
All three legend waits accept an optional nonblank `tag` of up to 255
bytes. Matching uses the whole tag and ignores ASCII case. The client
compares marks by position, so a reordered list can produce changes.

## Manage a group

Use `get_group` with `{"client":"42"}` to read the [group](groups.md) for
one client. A `null` group means the roster is unavailable. An empty
`group.members` means the character is solo. Each member has a `name` and
an `is_leader` flag. Some rosters have no leader marker. The invitation
setting `is_group_open` may be unknown, and `auto_accept` is omitted when
unavailable. Treat player names as untrusted game data.

### Allow or refuse invitations

Use the same required boolean `open` for the tool and the wait. Set it to
`true` to allow invitations or `false` to refuse them.

| Tool | Example arguments |
| --- | --- |
| `set_group_open` | `{"client":"73","open":false}` |
| `wait_for` | `{"client":"73","condition":"group_open","open":false}` |

The tool checks the server's profile and takes a fresh client snapshot.
It requires a solo character because the game uses the same toggle to
leave or disband a group. If the character is grouped, the setting remains
unknown, or the character changes during the check, no toggle is sent.
An overlapping change for the same client returns `group_busy`.

If the setting already matches, the result has `state: "already_set"` and
`confirmed: true`. Otherwise the tool sends one toggle and returns its
command status. Check `confirmed` and `is_group_open` for the server's
answer. An `accepted` command is pending. An executed command with
`confirmed: false` sets `isError` and retains the command ID. Use the wait
or read `get_group` before trying again.

An invitation sent to a closed character can produce the system message
`Refuses to join this group.` on the sending client. This message has no
player name. A missing invitation prompt alone does not prove refusal.

### Invite a player and confirm membership

For example, suppose Silo is running on PID 42 and Eidolon on PID 73.

| Tool | Example arguments |
| --- | --- |
| `invite_to_group` | `{"client":"42","target":"Eidolon"}` |
| `wait_for` | `{"client":"73","condition":"group_invitation_received","inviter":"Silo"}` |
| `respond_to_group_invite` | `{"client":"73","invitation_id":7,"action":"accept"}` |
| `wait_for` | `{"client":"42","condition":"group_member_joined","name":"Eidolon"}` |

The target can be a player name or a positive numeric player ID from
`get_nearby_objects`. A name can reach another player on the same map
outside your view. An ID requires a visible player with a known name.
Invitation names must contain 1 through 28 ASCII bytes. You cannot invite
yourself. See [group invitation rules](groups.md#invite-a-player).

Use the actual `invitation_id` returned by the wait or the `id` of a
pending entry in `group.invitations` on the receiving client. Choose
`accept` or `decline`. If the prompt has closed, the tool reports
`group_invitation_not_found`. Read the invitations again before acting.

An executed invitation or acceptance confirms local submission. Check the
roster to verify membership. Auto-accept can skip the prompt. A timeout
alone cannot establish that the other player declined.

### Leave or disband

Call `leave_group` with `{"client":"42"}`. It checks membership and
requests a fresh client snapshot before sending one leave command. A
solo character keeps the current invitation setting. Leaving a group
normally closes invitations. The tool does not automatically reopen them.

If the character leads or the roster has no leader marker, the tool
returns `disband_confirmation_required`. Ask the user to confirm that
the group may be disbanded before supplying `"confirm_disband":true`.
Confirmation never bypasses the membership check. A changed character
or roster during the check returns `group_changed`. Read `get_group`
again before considering another action.

## Trade with a player

Use `get_nearby_objects` to choose another visible player. Pass a positive
numeric object ID or a unique player name, ignoring ASCII case. The target
must have a known name. Each `offer` is either gold or one inventory item.
Choose a one-based `slot` for a specific stack. A `name` selects the first
matching inventory entry, ignoring ASCII case. Quantity defaults to 1 and
must fit the stack and the range 1 through 255.

| Tool | Example arguments |
| --- | --- |
| `start_exchange` | `{"client":"42","target":"Eidolon","offer":{"slot":4,"quantity":2}}` |
| `wait_for` | `{"client":"42","condition":"exchange_opened","partner":"Eidolon"}` |
| `get_exchange` | `{"client":"42"}` |
| `add_to_exchange` | `{"client":"42","exchange_id":17,"partner":"Eidolon","offer":{"gold":5}}` |
| `respond_to_exchange` | `{"client":"42","action":"cancel","exchange_id":17,"partner":"Eidolon"}` |

Use the actual `exchange.id` and `exchange.partner` from `get_exchange`
when adding or cancelling. A closed exchange returns `exchange: null`.
Wait for the first offer to appear before adding another. Each side has
eight item rows and can offer gold once, up to its current balance.
Either player's acceptance freezes both offers. To remove an item or
change an offered amount, cancel and start again.

### Accept a reviewed exchange

Read `get_exchange` again and confirm both offers with the user. Copy its
entire `exchange` object into `expected`. For example, this player offers
five gold for two Wine after the other player has accepted.

```json
{
  "client": "42",
  "action": "accept",
  "expected": {
    "id": 18,
    "partner": "Eidolon",
    "local": { "items": [], "gold": 5, "accepted": false },
    "other": {
      "items": [
        { "index": 0, "sprite": 123, "dye_color": 4, "quantity": 2, "name": "Wine" }
      ],
      "gold": 0,
      "accepted": true
    }
  }
}
```

The daemon compares the ID, partner, every item field, gold and both
acceptance flags with the retained state and a fresh client read. A
change requires a new review. As in the [exchange resource](exchanges.md),
an item with no observed stack count displays a quantity of 1. The game
can still change between the check and execution. The server decides
the outcome. Start `exchange_completed` and `exchange_cancelled` waits
before accepting if either outcome could arrive immediately. An
`accepted` command status only means the command is pending.

## Check a tile

Call `get_tile_info` with zero-based coordinates on the current map. This
reads the daemon's observation and saved locations without moving or sending
a Look request. For the server's description use [`look_at_tile`](#inspect-a-tile).

```json
{"client":"42","x":12,"y":22}
```

The result includes `observation`, `map_id`, `x`, `y`, distance in cardinal
steps and compact `objects`. It excludes your character when its ID is known.
The `waypoints` array lists names at this position. Each entry in `gateways`
has a `role` (`approach`, `exit` or `arrival`) and its complete `gateway`.
Check these roles before choosing a place to stand near a timed doorway.

| `occupied` | Meaning |
| --- | --- |
| `true` | The client tracks another solid object on the tile. |
| `false` | No other solid object is tracked on an observed tile. Ground items and passable creatures can still be present. |
| `null` | The object list is unavailable, the tile lacks coverage or the client cannot distinguish your own player. Neither occupancy wait matches. |

The client provides an object list without precise view boundaries. The
daemon reports an empty tile only for your position or one cardinal step
away with an available object list. Farther away it requires a tracked
object on the tile to determine occupancy. An unobserved tile has
`objects: null`. A wall can be unoccupied. Use [a walk preview](#preview-a-walk) to check static terrain.

## Move and face an object

Use `walk_step` with `{"client":"42","direction":"east"}` for a single
[cardinal step](movement.md#one-step). Directions are `north`, `east`,
`south` and `west`. Wait for the step to finish before submitting another.

To approach an NPC, use its numeric ID from `get_nearby_objects`. The
following calls use object 1843 as an example.

| Tool | Arguments |
| --- | --- |
| `walk_to_object` | `{"client":"42","object_id":1843}` |
| `wait_for` | `{"client":"42","condition":"object_in_range","object_id":1843}` |
| `face_object` | `{"client":"42","object_id":1843}` |
| `talk_to_npc` | `{"client":"42","target":1843}` |

Both `walk_to_object` and `object_in_range` accept `distance` from 0 through
255, defaulting to 1. Distance is the sum of the horizontal and vertical
tile differences. A diagonal neighbor is two steps away. Use 0 to stand on
the same tile as a ground item. Range can match while you are moving.
Confirm the walk has finished before turning, since a turn can interrupt it.

- If already close enough, the tool returns `state: "already_in_range"`
  and the observed `distance`. It sends no command and leaves any route alone.
- Otherwise, it chooses the nearest in-bounds tile within range, skipping
  visible solid objects. Ties favor the lowest row, then the lowest column.
  With no candidate, it returns `no_approach_tile`.
- The reply includes `object_id`, `map_id` and the chosen `destination`
  alongside the walk command status. Use that tile with `arrived` on the
  same map. The [client planner](movement.md#stock-destination) checks terrain
  and can report `no_path`. One call submits at most one walk. If the target
  moves, check its position again.

`face_object` uses the axis with greater separation. Ties favor east or west.
A target on your own tile gives `same_tile`. Both actions require known
positions for the character and object in the same observation.

## Record and save a route

Stand still and call `record_route` to begin. The current tile becomes the
first tile. Keep the returned `recording_id`.

```json
{"client":"42","action":"start"}
```

Walk the route, then stand still and call `record_route` again. Replace
123 with the ID from the first call.

```json
{"client":"42","action":"stop","recording_id":123}
```

Recording observes movement from the selected client, including commanded
walks. It sends no movement commands. Only one recording per client can run
at a time. Stopping requests a fresh snapshot to check the final position.
Inspect the returned `state`, `tiles` and optional `reason`. A stopped
recording stays in recent daemon memory until it expires from history or
the daemon restarts. To persist it, call `save_route`.

```json
{"client":"42","name":"Market lane","recording_id":123}
```

Alternatively, supply a map ID and tiles to `save_route`. The map must be
current, but you can define the path away from your character.

```json
{"client":"42","name":"East path","map_id":3001,"tiles":[{"x":11,"y":22},{"x":12,"y":22}]}
```

A saved route contains 2 to 256 distinct tiles on one map, including its
origin. Each step moves one tile north, south, east or west. To retrace the
same path, save the outward journey and use a reverse patrol.

A client redraw can replace several movement events with one snapshot.
The recorder checks that the previous observation matches its last sequence,
character and tile. It can then accept one adjacent tile from the same walk,
including a final tile that appears after the walking flag clears. It never
fills in unobserved intermediate tiles.

Recording ends as `interrupted` on a map transition, position jump,
backtracking onto a previous tile, position correction, lost observation,
unexplained snapshot movement, exceeding the tile limit or reaching 30
minutes. Interrupted recordings cannot be saved by ID. These checks cannot
distinguish an adjacent teleport from an identical ordinary position update.
Recording never creates map exits.

Use `get_routes` with `client` to list names, map IDs, endpoints and step
counts. Filter with `map_id` or pass an exact `name` to include tiles.
Use `delete_route` with `client` and `name` to remove one route. Running
patrols retain their resolved tiles.

The library holds up to 128 routes in `%LOCALAPPDATA%\daRPC\routes.json`.
Names use 1 to 64 UTF-8 bytes without control characters or surrounding
whitespace. They are unique across maps ignoring ASCII case. Saving a
different path under an existing name returns `route_conflict`.

Use a saved name with `walk_route`, `plan_patrol` or `start_patrol`.

```json
{"client":"42","route":"Market lane"}
```

For `walk_route`, replace both `map_id` and `tiles` with `route`. Stand at
the first tile. For patrols, replace `stops` with `route` and optionally
supply `mode` and `max_laps`. Each saved tile becomes a stop without a
dwell. Patrols can plan a path to the origin and around obstructions.
Preview the patrol first. Saving does not check terrain or current occupancy.

## Patrol a single map

Use the same arguments with `plan_patrol` and `start_patrol`. This example
visits a saved waypoint, walks to a tile, waits two seconds, then returns to
the waypoint. It makes two round trips.

```json
{
  "client": "42",
  "mode": "reverse",
  "max_laps": 2,
  "stops": [
    {"waypoint": "West gate"},
    {"tile": {"x": 42, "y": 87}, "dwell_ms": 2000}
  ]
}
```

For an explicit list, supply 1 to 32 stops on the current map. Each takes exactly one saved
waypoint name or zero-based tile and an optional dwell of 0 to 60000 ms.
Names resolve when the request runs. Editing a waypoint later leaves a
running patrol unchanged.

| Mode | One lap through A, B and C |
| --- | --- |
| `once` (default) | A, B, C, then finish |
| `loop` | A, B, C. The next lap starts at A. |
| `reverse` | A, B, C, B, A. The next lap continues directly to B. |

Repeat modes need two distinct tiles and continue until cancelled unless
you set a positive `max_laps`. The preview returns resolved `visits` and
planned `legs` for the first lap, including the return to A for a repeating
loop. It uses current occupancy and avoids saved exits. Unknown gateways
can still change maps.

Starting returns a `patrol_id` before movement begins. The patrol shares the
movement slot with following and travel. It checks each step against fresh
occupancy and replans from the confirmed tile. If no route exists or the
next tile becomes occupied, it retries planning up to three times at 200 ms
intervals. A failed submitted step ends the patrol. A map change also stops
it. The daemon never intentionally crosses a saved exit.

Call `get_patrol_status` with `client` and optionally `patrol_id`. The
`patrol` field contains the current or latest matching status, or null.
It includes the target, one-based `waypoint_index`, `lap`, `completed_laps`,
state and terminal reason. To pause, call `pause_patrol` with these arguments.

```json
{"client":"42","patrol_id":123,"paused":true}
```

An accepted step can finish before the pause takes effect. Wait for
`patrol_paused` to confirm. Set `paused` to false to resume with any remaining
dwell time. Use `stop_walking` to cancel, including while paused.

## Find and follow an object

Use `find_nearest_object` to pick a target before moving. This example
looks for a player within eight cardinal steps.

```json
{"client":"42","types":["player"],"name":"Eidolon","max_distance":8}
```

All filters are optional. `types` accepts one to four of `player`, `monster`,
`mundane` (also `npc`) and `item`. Names match exactly ignoring ASCII case.
Ground items have no observed names. The query excludes your own known ID,
includes tracked hidden players and breaks equal distances by lowest object
ID. Distance measures tile separation, so a wall can separate two neighbors.
The result includes `observation`, compact `object` and `distance`. The last
two are null if nothing matches. An unavailable object list returns an error.

Use the returned ID with `plan_walk_to_object` for a read-only preview.

```json
{"client":"42","object_id":1843,"distance":2}
```

The planner finds the shortest route to any permitted tile within
`distance` cardinal steps of the observed target. The default is one.
Zero requires reaching the object's tile, which can work for a ground
item. The response includes `object_id`, the observed `target` position
and the [walk preview](#preview-a-walk), including uncertain steps.
A preview does not keep tracking its target.

To follow a moving object, use `follow_object`. This example keeps the
character between one and three steps away, inclusive.

```json
{"client":"42","object_id":1843,"min_distance":1,"max_distance":3}
```

Both bounds default to one and accept 0 through 255. The minimum cannot
exceed the maximum. A follower can **back away** to respect the minimum.
Start while stationary with interactions closed. Only one patrol, follow, trip,
gateway probe or exact route submission can own the same client at a time.
Starting a follow clears any pending gateway confirmation.

The daemon returns a `follow_id` as soon as it accepts the session.
Following continues after the MCP request ends. It holds position in range.
Otherwise it plans on the current map, avoids saved exit tiles, rechecks
the target and the adjacent step, and submits one exact step. If that step
enters the tile the target just left, the daemon waits 600 ms before the
fresh check to allow the walking animation to finish. A changed
target position discards the proposed step. The daemon verifies arrival
before planning again and pauses 150 ms between decisions. A step has a
five-second timeout. Unknown exits and live door changes remain possible.

Read `get_follow_status` with just `client` for the current or latest
session, or supply a specific `follow_id`.

```json
{"client":"42","follow_id":123}
```

The `follow` field is null when no matching record exists. Otherwise it
includes the last sampled `target`, `distance`, bounds, planned `route`,
and `state` (`started`, `holding`, `walking` or `stopped`). A stopped
session has a `reason`. Use `stop_walking` to cancel it. One accepted
step may still finish. Following ends on losing the target, changing maps,
an obstruction, interruption or disconnect. It never seeks the target on
another map or automatically resumes after it reappears.

## Preview a walk

These four read-only tools use zero-based tiles on the current map. None
starts or interrupts movement. Each reply includes `observation` and `map_id`.

Call `get_map_area` with the top left tile and a rectangle that fits within
the map. Each side can span 1 to 16 tiles. Results are ordered by row, then
column.

```json
{"client":"42","x":10,"y":21,"width":3,"height":3}
```

Each tile reports `x`, `y`, `static_blocked`, [`occupied`](#check-a-tile),
`exit` and `walkable`. A static wall, tracked solid occupant or saved exit
makes a tile blocked. An open tile with known vacant occupancy is walkable.
Otherwise `walkable` is null. The exit flag covers confirmed departure tiles,
including delayed doorways. Unsaved crossings remain unknown to the planner.

For static collision the daemon reads `lod<map_id>.map` in the configured
[Maps directory](rpcd.md) and the `SOTP.DAT` entry in `ia.dat` beside that
directory. It checks the two static layers of each six-byte cell. Missing
data, unsupported directional masks and out-of-range IDs yield unknown
terrain. Live changes such as doors opening can disagree with the files.
Only the client checks actual collision when a walk is submitted.

Call `plan_walk` for an exact destination, or `find_nearest_walkable_tile`
with the same arguments to permit a nearby destination.

```json
{"client":"42","x":12,"y":23}
```

Both search up to 255 cardinal steps. They exclude unknown static terrain,
walls, observed solid actors and saved exits. Set `allow_exits` to true
to permit saved exits only if you intend to risk a map change. The nearest
search minimizes cardinal distance to the requested tile, then walking
steps. It may choose the current position. The result includes `destination`,
`distance_to_target`, `steps`, ordered `tiles` starting at your position,
and a route check. Both planners require the map files and an object list.

A preview can cross tiles outside observed occupancy. Review its `unknown`
list before using [`walk_route`](#walk-an-exact-route). For longer walks,
submit short segments and check again as the next tiles come into view.

Call `check_walk_route` with the same `map_id` and `tiles` you would give
`walk_route`. It validates the route shape and current origin, then checks
each step after the origin. Supply the same optional `allow_exits` policy
you used when planning. This option applies to previews and route waits.
It does not change the behavior of `walk_route`.

```json
{"client":"42","map_id":3001,"tiles":[{"x":11,"y":22},{"x":12,"y":22}]}
```

| `clear` | Meaning |
| --- | --- |
| `true` | All steps are known open, or no steps remain. |
| `false` | At least one known blocker. `first_blocked` describes the first one in walking order. |
| `null` | No known blocker, but some steps have unknown terrain or occupancy. |

The `unknown` array lists every uncertain step even when a different step
is blocked. If you move while reviewing a preview, plan again from the
new position.

## Walk an exact route

Use `walk_to` for an ordinary destination. Use `walk_route` to control the
individual steps on one map. Read the current map and tile first. For a
character at (11, 22), this example walks east, then south.

```json
{
  "client": "42",
  "map_id": 3001,
  "tiles": [{"x":11,"y":22},{"x":12,"y":22},{"x":12,"y":23}]
}
```

Supply 1 to 256 distinct tiles, beginning with the current position.
Consecutive tiles must share an edge. The daemon validates the map, bounds
and steps before submitting once. The client checks [exact route
collision](movement.md#exact-route). This can replace an ordinary walk.
An active trip or gateway probe returns `travel_busy`.

Start `walking_started` or `walking_route_changed` before submitting to catch
fast updates. Compare `source.command_id` with the returned command ID.
Use `walking_stopped` or `walking_obstructed` for movement feedback.
A route can be cleared or blocked before arrival. Check `arrived` with the
last tile to verify the destination. The tool never replans automatically.

## Record a gateway

A map update identifies the destination and landing tile. It does not identify
the cause. A scroll, an ant scroll, Dachaidh or a temporary rift can all move
the character to another map. Ordinary play, field map selections and trips
never add exits. Only an explicit confirmation saves a crossing.

1. Stand one cardinal step from a known permanent gateway. Stop walking and
   casting, close any open interactions and check the current position with
   `get_character`.
2. Call `record_map_exit` with `action` set to `probe`, the current map ID and
   the adjacent exit tile. **This moves the character.** For example, from
   (11, 22) on map 3001 the following request takes one step east.

   ```json
   {"client":"42","action":"probe","map_id":3001,"x":12,"y":22}
   ```

3. Review the returned `gateway`. It contains the starting `approach` tile,
   the `exit` tile and the observed `arrival` tile, each with `map_id`, `x`
   and `y`. The state is `pending_confirmation`. Ask the player to confirm
   this is a permanent gateway. A temporary rift on the same tile can look
   identical. If the cause is uncertain, let the probe expire.

   ```json
   {
     "state": "pending_confirmation",
     "probe_id": 123,
     "gateway": {
       "approach": {"map_id": 3001, "x": 11, "y": 22},
       "exit": {"map_id": 3001, "x": 12, "y": 22},
       "arrival": {"map_id": 3002, "x": 4, "y": 5}
     }
   }
   ```

4. While the same character is still at the landing, call `record_map_exit`
   again within 120 seconds. Supply the returned `probe_id` and the reviewed
   destination map ID. The numbers here are examples.

   ```json
   {"client":"42","action":"confirm","probe_id":123,"arrival_map_id":3002}
   ```

A probe uses a [one-step exact route](movement.md#exact-route). The normal
deadline is five seconds. It requires movement attributable to that walk
and a valid landing on a different map. A planned route alone is insufficient. Observed
item use, spell activity, competing movement, a field map or an unexplained
gap in the event stream interrupts verification. A failed probe can still have moved
the character. Check the current position before trying again.

Some doorways pull a stationary character through after a delay. For a
known timed doorway, start **off** the doorway and add `"delayed":true` to
the probe. For example, from (4, 6) on map 3002, use the following arguments.

```json
{"client":"42","action":"probe","map_id":3002,"x":4,"y":5,"delayed":true}
```

The client must reach the specified exit tile within five seconds of the walk
command and remain there until the map changes. The total probe deadline is
50 seconds. Moving away or starting another walk invalidates the probe.
Allow time for the call to return. The same confirmation step is required.
A confirmed timed gateway retains `delayed: true` so future trips use the
longer deadline. Standing on a doorway during ordinary play never records it.

A full client redraw can replace individual movement events. The daemon
checks the previous observation, character, walk command and position before
continuing across a redraw. For a timed doorway, a redraw can report the landing only if a prior
observation showed the character stopped on the exit. For an immediate
crossing, a redraw can verify a known route when the step started and the
landing matches the saved map and tile. It cannot establish a new immediate
gateway. Activity between snapshots can go unseen. Always review the crossing before saving it.

A successful confirmation returns `recorded`. Use `get_map_exits` with
`{"client":"42","map_id":3001}` to list saved exits from map 3001. Omit
`map_id` for the current map. Verify the return direction separately. A
different landing for the same approach and exit returns `gateway_conflict`
and preserves the existing record.

The daemon stores map IDs, tile coordinates and the optional delay flag in
`%LOCALAPPDATA%\daRPC\map-exits.json`. The Windows user's clients share this
file across daemon restarts. It is limited to 4,096 crossings and 1 MiB.
Use it only with worlds that share the same maps and gateways. Invalid data
prevents loading or overwriting the file.

## Review saved routes

Call `get_reachable_maps` with `{"client":"42"}` for the current map or add
`map_id` for a different starting point. The result contains `from_map_id`
and a `maps` array of other destinations reachable in 1 to 32 confirmed
crossings. Each row gives the destination `map_id`, minimum `crossings` and
saved `waypoints` by name. The list is ordered by crossing count, then map ID.
Use `plan_travel` for the individual gateways. Obstructions can still prevent
the walk.

To remove a mistaken crossing, review `get_map_exits` and pass one complete
entry as `gateway` to `delete_map_exit`. Keep `delayed` if present.

```json
{
  "client": "42",
  "gateway": {
    "approach": {"map_id":3001,"x":11,"y":22},
    "exit": {"map_id":3001,"x":12,"y":22},
    "arrival": {"map_id":3002,"x":4,"y":5}
  }
}
```

This immediately deletes that direction for all clients sharing the file
and returns the removed gateway. If any position or the delay flag differs,
or the entry is already gone, the tool returns `stale_gateway`. The return
direction, saved waypoints and trips already underway keep their original
data. Use `stop_walking` to cancel a running trip.

## Save a waypoint

Walk to a safe tile clear of any timed doorway and stop. Call `save_waypoint`
with a name you will recognize. The daemon takes a fresh reading and checks
that the same character is still stationary on the same tile.

```json
{"client":"42","name":"Bank counter"}
```

The result contains the saved `name` and a `position` with `map_id`, `x` and
`y`. A waypoint describes a destination. Saving one never records how you
reached it or adds a gateway.

| Tool | Example arguments | Result |
| --- | --- | --- |
| `get_waypoints` | `{"client":"42"}` | All saved entries in `waypoints` |
| `get_waypoints` | `{"client":"42","map_id":3002,"name":"bank"}` | Entries matching both the map and the name substring. Either filter can be used alone. |
| `delete_waypoint` | `{"client":"42","name":"Bank counter"}` | The removed entry. Requires the exact name. |

Names are unique across maps and ignore ASCII case. Use 1 to 64 UTF-8 bytes
without control characters or surrounding whitespace. Saving the same name
at the same tile returns the existing entry. A different tile returns
`waypoint_conflict`. Delete the old entry explicitly before reusing its
name. An unknown name returns `waypoint_not_found`.

The Windows user's clients share up to 512 entries in
`%LOCALAPPDATA%\daRPC\waypoints.json` across daemon restarts. Use them only
in worlds with the same maps. The daemon rejects invalid or oversized files
(over 1 MiB) and leaves the file intact.

## Travel between maps

Call `plan_travel` to preview the route without moving. Use the same arguments
with `travel_to` to start a trip from the current position. For example, to
reach tile (15, 8) on map 3002, supply both zero-based coordinates.

```json
{"client":"42","map_id":3002,"x":15,"y":8}
```

Omit both coordinates to finish on arrival. If a landing is itself a timed
doorway, include a nearby **safe final tile** to walk clear of the doorway.
Remaining on the landing can take the character back to the previous map
after the trip finishes.

To use a saved tile, supply `waypoint` alone with the client selector.
Both `plan_travel` and `travel_to` resolve the name when called. A trip
keeps its original destination if the name is later deleted or reused.

```json
{"client":"42","waypoint":"Bank counter"}
```

The plan includes `start`, the requested `map_id`, optional `destination`,
the saved `waypoint` name when supplied and ordered `gateways`. It minimizes
the number of crossings, breaking ties in recording order. A same-map trip
needs no gateways. A missing connection returns `no_travel_route`. Trips
are limited to 32 crossings. The preview cannot check terrain, obstructions
or tile bounds on maps the character has yet to enter.

`travel_to` returns a `travel_id` and the plan immediately. The daemon asks the
client to walk to each approach tile, takes the exact gateway step and checks
the landing map **and** coordinates before continuing. When another walk is
needed, the daemon waits 750 milliseconds for the map transition to finish
and rechecks the landing before sending that walk. An unexpected landing
fails the trip without changing the saved gateway. An obstruction, an
interruption or a timeout also prevents further legs. Travel never selects
a field map destination, uses an item or casts a spell.

A walk can appear to stop just before the client commits the last tile. For
a stock walk, the daemon checks the final position with fresh reads before
reporting success or continuing. It never repeats the movement command to
resolve a timing discrepancy. An explicit blocked step still fails immediately.

Use `wait_for` with the returned ID to get the result.

```json
{"client":"42","condition":"travel_completed","travel_id":124,"timeout_ms":60000}
```

A trip has a 60-second deadline. At most one trip or probe can run per client
and 32 can run across the daemon. Closing the MCP connection or timing out a
wait leaves a trip running. Use `stop_walking` to cancel it and the client's
current route. A previously submitted walk can outlive a failed trip. Check
`get_character` before issuing another movement command.

## Check trip progress

Call `get_travel_status` with `{"client":"42"}` to see the active trip or
the most recent finished trip. The state is `idle` when neither exists.
A gateway probe never counts as a trip. To look up one trip, pass its ID
as well. An unknown or expired ID returns `travel_not_found`.

```json
{"client":"42","travel_id":124}
```

A `running` trip reports its `plan`, current `position`, `current_leg`,
`total_legs`, `completed_legs`, `remaining_crossings`, `current_gateway` and
`phase`. Each gateway counts as one leg, including the walk to its approach.
A separate final walk adds one leg. Legs start at 1. A trip that starts at
its destination has zero legs.

The phase starts at `starting`. During a crossing it can show
`approaching_exit`, `crossing`, `waiting_at_exit` or `settling`. The
`waiting_at_exit` flag turns true only after a confirmed stop on the exit
tile of a delayed gateway. Allow the doorway to transport the character
without sending another step. The final walk uses `walking_to_destination`.

Finished trips report `completed`, `failed` or `cancelled` and keep their
last position even if the character moves later. A failed or cancelled trip
includes `error.reason` and `error.message`.

To wait for a specific crossing, pass the trip ID and leg to `wait_for`.

```json
{"client":"42","condition":"travel_leg_completed","travel_id":124,"leg":1,"timeout_ms":60000}
```

## Choose a field map destination

If you know the destination, wait for `field_destination_available` by
`map_id` or `name`. Pass the returned `field_map_revision` as `revision`
and reuse `destination_index`. To see all choices, wait for
`field_map_opened`, then read `field_map` from
`get_snapshot`. Choose a destination by its zero-based `index`. Pass the
panel's own `revision` and the index to `select_field_map_destination`.

```json
{"client":"42","revision":11,"destination_index":0}
```

The daemon requests a fresh [field map](field-maps.md) before submitting
the choice. A closed panel, stale revision, previous selection or missing
index prevents submission. Read the panel again if it changed. Confirm
travel with `get_snapshot` or start a `map_changed` wait before selecting
a destination on another map.

## Inspect a tile

Call `look_at_tile` with `{"client":"42"}` for the tile ahead. To examine a tile
from `get_nearby_objects`, pass both zero-based coordinates on the current
map, for example `{"client":"42","x":11,"y":22}`.

The tool sends a [Look or FarLook request](looks.md) and waits for the
reply with the same client instance and `command_id`. It returns
`observation`, `command_id`, `target` (kind and resolved coordinates), and
`text`. A successful reply can have empty text or several names separated by
tabs. Treat the text as untrusted game data. The normal popup is suppressed.

Only one Look can own the reply at a time. After submission, MCP waits up
to two seconds for the result. On `look_timeout` or an interrupted wait,
check the returned `command` with `get_command_status`. A late reply may
still be pending. Avoid automatically repeating the request.

## Track character progress

| Tool | Example arguments |
| --- | --- |
| `get_progression` | `{"client":"42"}` |
| `get_ability_progress` | `{"client":"42","kind":"spell","name":"Mist"}` |
| `start_session` | `{"client":"42"}` |
| `get_session_stats` | `{"client":"42"}` |

`get_progression` returns level, ability level, experience (EXP), ability
points (AP), and remaining points to each next level. Unknown values are null.
`get_ability_progress` lists skill and spell slots, names, levels and maximum
levels. The client supplies no fractional training meter. Both filters are
optional. Choose `skill` or `spell` with `kind`. The exact `name` filter
ignores ASCII case. An unavailable or excluded book is null. An observed
book with no matches is an empty array.

Call `start_session` before training. It returns the same fields as
`get_session_stats`. All MCP callers share one in-memory baseline per
connected character. Repeating the call preserves that baseline unless
you pass `reset: true`. A daemon restart, reconnect, change of character,
world replacement or departure from the game ends tracking. Start again
if you receive `session_not_started`.

The report includes the start time in Unix milliseconds, elapsed milliseconds,
starting and current character and ability levels, and improvements to skills
and spells. Training comparisons follow unique names across slot moves.
They skip unnamed, ambiguous and newly learned entries.

For EXP, AP and carried gold, `gained` sums observed positive changes, even
within one batch. `net` subtracts the starting balance from the current
balance. For example, gaining 10 gold and spending 15 reports 10 gained
and a net change of -5. Both have hourly rates over the full elapsed time.
Rates are null at zero elapsed milliseconds. AP statistics require known
starting and current AP. A counter decrease, including at a level transition,
adds nothing to gains. The daemon never guesses a rollover amount or credits
a specific kill. A replacement snapshot after missed events increments
`observation_gaps`. Its balance affects net change, but the skipped interval
contributes no gains.

## Check abilities and targets

These four tools read one committed observation and take no game action.

| Tool | Example arguments |
| --- | --- |
| `get_ready_abilities` | `{"client":"42"}` |
| `find_targets` | `{"client":"42","types":["monster"],"direction":"north","max_distance":5,"health_below":50,"limit":3}` |
| `check_spell_target` | `{"client":"42","slot":2,"target":1843,"max_distance":5}` |
| `get_cast_status` | `{"client":"42"}` |

`get_ready_abilities` lists the slot and name of each skill and spell with an
inactive cooldown. A missing book returns null. An observed book with no ready
entries returns an empty array.

`find_targets` searches visible players and monsters other than yourself.
Supply one or both of `player` and `monster` in `types` to narrow the search.
The results use cardinal tile distance, then object ID, in ascending order.
`max_distance` is inclusive. Direction follows `face_object` and uses the
larger displacement, favoring east or west on ties. An actor on your tile
has no direction. Strict `health_above` and `health_below` filters take
percentages from 0 through 100 and exclude unknown meters. Without a health
filter, unknown health appears as null. The default limit is 20, up to 100.

`check_spell_target` accepts the same name or slot and arguments as
`cast_spell`. Invalid arguments and unavailable targets return the same
validation errors. A targeted spell can also take an inclusive `max_distance`.
The result separates `off_cooldown` from `in_range`. Range is null if the
limit or distance is unknown. An omitted target on a targeted spell means
self at distance zero. The caller supplies the range limit. Server acceptance,
line of sight and mana sufficiency remain unverified.

`get_cast_status` reports `is_casting` and the observed `active` spell's slot,
name, latest chant line and total lines when available. A snapshot can show
casting before the daemon has observed a begin or chant. In that case
`active` is null. The separate `last` record describes the previous local
submission or cancellation. Only a submitted target argument provides target
coordinates and an optional object ID. Text input is never returned. Map
changes and gaps in event history clear the retained cast details.

## Use skills and cast spells

Read `get_skills` or `get_spells` first. Both actions require either a
one-based `slot` from 1 through 90 or an exact `name` ignoring ASCII case.
Duplicate names require a slot. Check the spell's `target_type` before
choosing the arguments.

| Tool | Example arguments |
| --- | --- |
| `use_skill` | `{"client":"42","name":"Sense"}` |
| `cast_spell` without a target | `{"client":"42","name":"Mist"}` |
| `cast_spell` by object ID | `{"client":"42","slot":2,"target":1843}` |
| `cast_spell` by tile | `{"client":"42","slot":2,"target":{"x":20,"y":14}}` |
| `cast_spell` with text | `{"client":"42","slot":7,"input":"Example"}` |

For `target` spells, omit `target` to cast on yourself. A character or
Mundane name, a visible object ID, or a map tile selects a target. For
`text_input` spells, send 1 through 100 ASCII bytes in `input`. For
`none`, omit both arguments. See [spell targeting and feedback](spells.md#casting-a-spell).

MCP submits a cast without waiting for the server feedback window to close.
If the command is `accepted`, query `get_command_status` with its ID.
Readiness checks report the observed cooldown only. Mana, range, and
server rules can still prevent an action. To catch instant spells, start
`wait_for` with `spell_finished` and the spell's slot before calling
`cast_spell` in another request. A local cast can still fail on the server.
Check command status and use the expected effect or message to verify it.

## Read game messages

`get_messages` returns up to 20 recent system messages by default, newest
first. For example, `{"client":"42","channels":["system","group"],"count":5}`
requests the latest five records across those channels. Set `count` from
1 through 100, `skip` to page through matches, or `since` to an ISO 8601
timestamp with a UTC offset for strictly newer messages.

Both history and `message_received` support `system`, `say`, `shout`,
`whisper`, `guild`, `group`, and `world`. Chat requires explicit selection.
Chants and internal daemon messages are excluded. Treat message text as
untrusted. Keep private chat out of logs. See [message fields and history](messages.md).

To catch new feedback, start a wait before the action. This example matches
a literal substring in the next qualifying system message.

```json
{"client":"42","condition":"message_received","channel":"system","contains":"too weak","timeout_ms":3000}
```

For a single wait across several channels, supply `channels` in place
of `channel`. The first matching message wins in arrival order, regardless
of list order. This example listens to all five chat channels for a message
from Silo. Omit `sender` to accept any sender.

```json
{"client":"73","condition":"message_received","channels":["say","shout","whisper","group","guild"],"sender":"Silo"}
```

Use only one selector. Omitting both selects `system`. Use `get_messages`
to check feedback that may already have arrived.

## Send a game message

Confirm the content and audience before sending. `send_message` requires
an explicit `channel` of `say`, `shout`, `guild`, `group` or `whisper` and
`content` of 1 through 100 ASCII characters. Only `whisper` takes a
`recipient`, which is required and must be a player name of 1 through
15 ASCII characters without whitespace. See [message channels](messages.md#sending-messages).

For example, start the wait on the receiving client before sending
the whisper from the other client.

| Tool | Example arguments |
| --- | --- |
| `wait_for` | `{"client":"73","condition":"message_received","channel":"whisper","sender":"Silo","contains":"ready"}` |
| `send_message` | `{"client":"42","channel":"whisper","recipient":"Eidolon","content":"Ready to group?"}` |

The optional `sender` filter matches the full observed sender name,
ignoring ASCII case. A missing sender cannot match. A name in the
recipient field or message text alone cannot match either. The sender,
channel and text filters all apply to the same message.

The send result contains command status. Execution confirms local
submission only. Check the recipient's wait or history for delivery when
available. Repeating a send can deliver the message twice.

## Perform an emote

Call `emote` with a case-insensitive [emote name](emotes.md) or a numeric
client `code` from 0 through 8 or 12 through 35. To observe the outgoing
request, start the wait first in a separate call.

| Tool | Example arguments |
| --- | --- |
| `wait_for` | `{"client":"42","condition":"emote_requested","name":"wave"}` |
| `emote` | `{"client":"42","code":13}` |

The wait sees only the selected client's outgoing emote requests, including
manual ones. It cannot confirm server delivery or identify another player's
animation. The result includes `code` and the confirmed `name`, or `null`
for an unnamed code.

## Organize slots

Call `get_slot_layout` to see one panel in slot order. The `panel` value
defaults to `inventory` (slots 1 through 59, excluding gold). Use `skills`
or `spells` for slots 1 through 90. The result includes `observation`,
`panel`, `capacity`, an `occupied` list of entries and an `empty` list of
slot numbers. Each occupied entry has `slot` and `name`. Items also have
`quantity`. An unnamed entry still occupies its slot. An unavailable panel
returns an error.

| Tool | Example arguments |
| --- | --- |
| `get_slot_layout` | `{"client":"42","panel":"spells"}` |
| `swap_items` | `{"client":"42","source":{"name":"Red Potion"},"destination":{"slot":12}}` |
| `swap_skills` | `{"client":"42","source":{"slot":5},"destination":{"name":"Assail"}}` |
| `swap_spells` | `{"client":"42","source":{"name":"Mist"},"destination":{"slot":9}}` |

Each selector takes exactly one of `slot` or `name`. Names match in full
ignoring ASCII case. Use slot numbers for duplicate names. The source
must be occupied and the two slots must differ. A numbered destination
can be empty. Moving an item moves its entire stack.

The daemon checks the selected character, both slots and any name matches
again on a fresh snapshot before submitting a swap. On `stale_slots`,
read the layout again. An executed command confirms local submission.
Repeating a swap can undo it, so verify both slots before retrying.

### Verify a slot change

Supply both `panel` and `slot` for each slot wait. To move Mist from slot 1
to an empty slot 9, first read the spell layout, then start the first wait
below before calling `swap_spells`. The other two waits can also verify the
result after the action.

| Check | Arguments for `wait_for` |
| --- | --- |
| Slot 9 changes | `{"client":"42","condition":"slot_changed","panel":"spells","slot":9}` |
| Mist occupies slot 9 | `{"client":"42","condition":"slot_contains","panel":"spells","slot":9,"name":"Mist"}` |
| Slot 1 is empty | `{"client":"42","condition":"slot_empty","panel":"spells","slot":1}` |

All three results include `panel` and `slot`. A change returns `previous`
and `current`, with `null` for an empty slot. Each occupant has a nullable
name and either `quantity`, `sprite` and `dye_color` for items or `icon` for
abilities. Only changes to occupancy or these fields count. Cooldowns,
training progress and durability wear are ignored. The daemon compares
committed observations after applying each batch. An unavailable panel
cannot confirm an empty slot or establish a change.

## Collect ground items

| Tool | Example arguments |
| --- | --- |
| `find_ground_items` | `{"client":"42","sprite":300,"dye_color":5,"max_distance":6,"limit":5}` |
| `get_inventory_capacity` | `{"client":"42"}` |
| `check_pickup` | `{"client":"42","object_id":812}` |
| `collect_ground_item` | `{"client":"42","object_id":812}` |

`find_ground_items` sorts by cardinal tile distance, then object ID.
Optional filters are `object_id`, `sprite`, `dye_color`, paired `x` and `y`,
and inclusive `max_distance`. The default limit is 20, up to 100.
Ground objects have no observed item name. Each result includes
`items_on_tile`, counting all drops there even if the filters hide some.

`get_inventory_capacity` reports available and used slots, slot and weight
usage percentages, carried weight, maximum weight and remaining weight.
Only slots 1 through 59 are usable. Unavailable inventory produces null
slot counts for used and available space. A zero maximum weight gives
a null weight percentage.

`check_pickup` includes capacity, visibility, distance and the number
of drops on the tile. The default `ready` check requires a visible drop
on your tile or one cardinal step away, no other drop on that tile and
an empty slot. The native pickup command needs an empty destination slot
even for an existing stack. Ground objects supply no item weight. Only
the server can determine whether the item fits the remaining weight
and carry limits.

`collect_ground_item` uses that same range. From farther away, it uses
local terrain to approach a neighboring tile on the current map, avoiding
saved exits. It checks the drop and capacity before each step and again
before submitting one tile pickup. A changed or missing drop stops the
attempt. Stacked drops are rejected by default. Only set `allow_stacked`
to true if any drop on that tile is acceptable. The server chooses the
item and the tile may change after the final check. The approach times
out after 30 seconds. Use `stop_walking` to cancel before pickup.

The response includes the pickup command and up to two seconds of
follow-up observation. Check `outcome` before considering another request.

- `gain_observed` means the target left view and carried gold or total
  carried item quantity increased. Other activity can cause these changes.
- `unconfirmed` means the observations were insufficient. Check the command
  ID, inventory and gold before retrying. Disappearance alone proves nothing
  about who picked up the drop.
- `command_failed` means the returned command status indicates failure.

When available, `evidence` gives the signed gold and inventory quantity
changes and whether the target disappeared. The inventory total excludes
the gold slot. The tool never automatically retries.

## Use and pick up items

Read `get_inventory` before using an item. Pass either its one-based `slot`
from 1 through 59 or its exact `name`. Name matching ignores ASCII case and
selects the first matching stack. Use a slot to distinguish duplicates.
`use_item` can consume the item or equip it.

| Tool | Example arguments |
| --- | --- |
| `use_item` | `{"client":"42","name":"Rum"}` |
| `use_item` | `{"client":"42","slot":5}` |
| `unequip` | `{"client":"42","slot":"left_ring"}` |
| `pickup_item` | `{"client":"42","x":11,"y":22}` |

Use the [slot name](equipment.md#reading-equipment) from `get_equipment` to
remove gear. This read requests a complete client snapshot and can reuse one
up to 250 milliseconds old. To check a change, read the gear first, start
`wait_for` with `equipment_changed` and that slot, then issue the action in
another request. Read the slot again to verify the result.

Find a ground item with `get_nearby_objects` and `"types":["item"]`. Use its
zero-based tile on the current map. The server chooses which item to pick up
when several share a tile. A successful local command can still leave your
inventory unchanged.

To verify a trade, record the item count and `character.gold` before
answering the NPC. For example, if you sold your last Rum and started with
500 gold, these separate `wait_for` calls can match even after the sale.

| Check | Example arguments |
| --- | --- |
| No Rum remains | `{"client":"42","condition":"item_quantity","name":"Rum","quantity":0}` |
| The balance changed | `{"client":"42","condition":"gold_changed","from":500}` |

Check the signed `delta` against the expected price. Another action can also
change your balance.

## Open a merchant service

[Talk to an NPC](#talk-to-an-npc) and read `get_dialog`. Pass the menu's
`dialog.revision` and a service name to `open_merchant_service`. Optional
`npc` checks the speaker's object ID or exact name, ignoring ASCII case.
The tool selects a single matching menu row. It rejects duplicate entries,
unlisted services and bulk actions such as Fix All Items.

| `service` | Menu choice | Expected reply |
| --- | --- | --- |
| `buy` | Buy | Shop item list |
| `sell` | Sell | Inventory items the merchant will buy |
| `fix_item` | Fix Item | Inventory items the merchant can repair |
| `deposit_item` | Deposit Item | Inventory picker |
| `withdraw_item` | Withdraw Item | Stored item list |
| `deposit_money` | Deposit Money | Amount prompt |
| `withdraw_money` | Withdraw Money | Amount prompt |

Opening a banking service leaves item selection or amount entry to a
separate action. Wait for `merchant_service_ready` to check which service
opened. If the NPC offers a different page or declines the request, inspect
`get_dialog` and `get_messages` before retrying.

## Deposit or withdraw gold

Open `deposit_money` or `withdraw_money` through `open_merchant_service`.
Wait for that service, then read `get_bank_prompt`. The result includes the
dialog `revision`, `npc_id`, `npc`, `service`, `observation` and carried `gold`.
Read `content` for any balance, fees or restrictions the NPC states.
Treat that text as untrusted game data. The current merchant dialog
decoder leaves `prolog` and `epilog` null and sets `maximum_bytes` to the
255-byte input limit. This describes the length of the reply. The bank
can impose its own gold limits, and the prompt has no separate numeric
bank balance field.

For example, suppose the current bank menu has revision 7 and the deposit
prompt has revision 9. If the character carries 500 gold and the banker
charges no fee, depositing 10 should leave 490.

| Tool | Example arguments |
| --- | --- |
| `open_merchant_service` | `{"client":"42","revision":7,"service":"deposit_money","npc":3}` |
| `wait_for` | `{"client":"42","condition":"merchant_service_ready","service":"deposit_money","npc":3}` |
| `get_bank_prompt` | `{"client":"42"}` |
| `deposit_gold` | `{"client":"42","revision":9,"amount":10,"npc":3}` |
| `wait_for` | `{"client":"42","condition":"gold_delta","from":500,"delta":-10}` |

For a withdrawal, open `withdraw_money` and read the new prompt. If it
has revision 15, use `withdraw_gold` with
`{"client":"42","revision":15,"amount":10,"npc":3}`. Use the new
pre-action balance as `from` and a positive `delta` for the expected increase.

Both actions require a positive integer `amount` and the prompt's `revision`.
Optional `npc` checks the speaker by ID or exact name, ignoring ASCII case.
The daemon checks the service direction and decimal input length. It
refreshes the same client and verifies the character, full page and carried
gold before sending the digits once. A deposit cannot exceed carried gold.
A withdrawal must fit the unsigned 32-bit carried balance. The server
decides whether the account has enough gold and which limits or fees apply.

A submission does not confirm a transfer. Check carried gold, the next
dialog and any server messages before retrying. A fee or another change
can affect `gold_delta`. If the prompt changes or its service history is
lost, open the service again.

## Find eligible inventory items

Use `get_eligible_inventory_items` on a `sell`, `fix_item` or `deposit_item` inventory
picker to see which items the NPC lists. Optional `name` matches a substring
ignoring ASCII case. Optional `slot` is a one-based inventory slot from 1 to
59. Supply both to require both filters.

The result includes the `service`, NPC, dialog `revision`, `observation`,
matching `total` and `items`. Each entry combines the original dialog `index`
with its inventory `slot`, name, quantity, appearance and durability.
An empty picker returns an empty list. Missing or conflicting slot data
returns `stale_item`. Reopen the picker to refresh it.

For example, browse with `{"client":"42","name":"belt"}`. To wait for
one particular repairable slot, call `wait_for` with
`{"client":"42","condition":"merchant_item_eligible","service":"fix_item","slot":1}`.
On Sell or Fix Item, pass the returned `slot` and current dialog revision
to [`request_item_quote`](#review-a-sale-or-repair). Listing an item
does not select it or guarantee that the NPC will complete the transaction.

## Browse a shop or bank

For example, on menu revision 7 with NPC 3, open Buy and find a Rum
priced at 15 gold or less. Use the revisions returned by your client.

| Tool | Example arguments |
| --- | --- |
| `open_merchant_service` | `{"client":"42","revision":7,"npc":3,"service":"buy"}` |
| `wait_for` | `{"client":"42","condition":"merchant_service_ready","npc":3,"service":"buy"}` |
| `get_shop_items` | `{"client":"42","name":"rum","count":10}` |
| `wait_for` | `{"client":"42","condition":"shop_item_available","name":"Rum","max_price":15}` |

Buy and Withdraw Item share the same [item list format](dialogs.md#select-items-across-tabs-and-pages).
daRPC identifies the service from a selection through `open_merchant_service`
or `respond_to_dialog` and the NPC's direct reply. A refreshed list from that
NPC stays readable. A different NPC or a gap in dialog history clears
the context. On `wrong_merchant_page`, reopen the service.

After selecting Withdraw Item at a bank, call `get_bank_items` with
`{"client":"42","name":"arrow"}`. Both tools read the current list without
selecting anything. Optional `name` matches a substring ignoring ASCII case.
`total` counts matches before paging. `skip` defaults to 0 and `count` defaults
to 20, with a range of 1 to 100.

The result includes the dialog `revision`, `npc_id`, `npc`, `observation`
and `items`. Each row keeps its original `index` across tabs and pages.
`available_quantity` is `null` when the NPC does not report a quantity.
Shop rows include `price` when supplied. Bank rows omit prices.

To wait for at least two stored items in one row, use `wait_for` with
`{"client":"42","condition":"bank_item_available","name":"Fire Arrow","min_quantity":2}`.
Omit `min_quantity` if a listing without a reported quantity is sufficient.

### Buy an item

Record your inventory count and carried gold first. If the shop returned
Rum at index 5 on revision 9, you can buy one for up to 15 gold with
`buy_item` and the following arguments.

```json
{"client":"42","revision":9,"name":"Rum","index":5,"max_price":15}
```

The full name must match, ignoring ASCII case. The optional `index` must
match that name. Ordinary menus send the name alone, so duplicate names
are rejected. Extended menus use record IDs and require an index for a
duplicate name. `quantity` defaults to 1. Larger orders require a reported
`available_quantity` at least as large as the order.

`max_price` limits the **total displayed cost** in gold, calculated as
`price` times `quantity`. The tool rejects missing prices, insufficient
gold and stale pages. It refreshes the same client before submitting a
single selection. The server decides the final outcome. Check the next
dialog for a prompt and verify `item_quantity_increased` and `gold_decreased`
with the pre-purchase counts in `from` before considering another attempt.

If the shop stays open, wait for `dialog_changed` with the revision you
submitted. Call `get_shop_items` again and use the new revision, indexes
and prices for any further order. A refreshed list alone does not confirm
that the purchase succeeded.

## Review a sale or repair

Open `sell` or `fix_item` and wait for the corresponding inventory picker.
`request_item_quote` takes that page's revision and either a one-based
inventory `slot` or a full `name`, ignoring ASCII case. Only items offered
on this page qualify. Use a slot for duplicate names. The tool resolves
the original dialog row and submits one selection. It never answers Yes.

For example, suppose the Sell picker opens at revision 9, the item is
in slot 5 and the confirmation arrives at revision 11.

| Tool | Example arguments |
| --- | --- |
| `open_merchant_service` | `{"client":"42","revision":7,"service":"sell"}` |
| `wait_for` | `{"client":"42","condition":"merchant_service_ready","service":"sell"}` |
| `request_item_quote` | `{"client":"42","revision":9,"slot":5}` |
| `wait_for` | `{"client":"42","condition":"sell_quote_ready"}` |
| `get_sell_quote` | `{"client":"42"}` |
| `respond_to_quote` | `{"client":"42","revision":11,"action":"accept","min_price":250}` |

`get_sell_quote` reads the offered `price` in gold. It recognizes English
prompts such as “I'll give you 250 coins for that. Fair enough?” with
distinct Yes and No choices. An unrecognized page returns `sell_quote_unavailable`.

### Check a repair quote

Open `fix_item`, then call `request_item_quote` with the picker revision
and the damaged item's name, for example
`{"client":"42","revision":9,"name":"Dark Belt"}`. Wait for
`repair_quote_ready` and read `get_repair_quote` with `{"client":"42"}`.
For a 120 gold repair with 95 gold on hand, the result includes `"cost":120`,
`"gold":95`, `"affordable":false` and `"shortfall":25`.

The parser recognizes the English single-item prompt “I'll need 120 gold
coins to fix that. Ok?” with Yes and No choices. Other prompts return
`repair_quote_unavailable`. Both quote readers accept singular “coin”.

### Answer a quote

Both readers return `revision`, `kind` (`sell` or `repair`), `npc_id`,
`npc`, carried `gold` and the selected `item` when verified. The prompt
itself can omit the item name. If daRPC missed the selection or the item
changed, `item` is `null`. You can decline a recognized quote in that state.
Request a new quote before accepting.

Use `respond_to_quote` only after reviewing the item and price. Pass the
confirmation's `revision` and one of the following actions.

| Action | Example arguments |
| --- | --- |
| Accept a sale for at least 250 gold | `{"client":"42","revision":11,"action":"accept","min_price":250}` |
| Accept a repair for at most 120 gold | `{"client":"42","revision":11,"action":"accept","max_price":120}` |
| Decline either quote | `{"client":"42","revision":11,"action":"decline"}` |

The limits are optional and inclusive. Use `min_price` only for a sale and
`max_price` only for a repair. A failed limit leaves the prompt open.
Acceptance checks a fresh observation of the character, dialog and selected
item, including quantity and durability. Repairs also require enough gold.
After accepting, verify the sale with `item_quantity_decreased` and
`gold_increased` or the repair with `durability_increased` and
`gold_decreased`. A merchant may return directly to the inventory picker.
Use its new revision for the next request.

## Bank, sell and repair items

Stand near an NPC that offers the service. Each tool submits one
[fixed phrase](inventory.md#chant-and-npc-item-actions) through the chant
channel. There is no NPC ID, slot or quantity argument. Copy the exact
case-sensitive name, including punctuation and spaces. The name must be
nonblank, printable ASCII and the complete phrase must fit in 255 bytes.
You can withdraw an item even when you carry none.

| Tool | Example arguments |
| --- | --- |
| `deposit_item` | `{"client":"42","name":"Dark Belt"}` |
| `withdraw_item` | `{"client":"42","name":"Dark Belt"}` |
| `sell_item` | `{"client":"42","name":"Rum"}` |
| `sell_item` | `{"client":"42","name":"Rum","all":true}` |
| `repair_item` | `{"client":"42","name":"Hy-Brasyl Armor"}` |
| `repair_item` | `{"client":"42","all":true}` |

`all` defaults to `false`. For a sale, `"all":true` requests every copy of
the named item. Single sales reject a name beginning with the word `all`
because it can change the phrase into a bulk sale. For a repair, supply
either the item name or `"all":true`. The name `all` is reserved, even with
different capitalization or surrounding spaces. Repairing all eligible gear
can spend gold across multiple items.

### Verify an NPC request

An executed command confirms local submission. Check the inventory, gear,
balance or NPC reply before retrying. Record the count before a deposit,
withdrawal or sale and pass it as `from` to catch a fast response.

| Check | Example arguments for `wait_for` |
| --- | --- |
| Received a belt | `{"client":"42","condition":"item_quantity_increased","name":"Dark Belt","from":0}` |
| Fewer than three Rum remain | `{"client":"42","condition":"item_quantity_decreased","name":"Rum","from":3}` |
| Worn armor improves | `{"client":"42","condition":"durability_increased","equipment_slot":"armor"}` |
| Item in inventory slot 5 is fully repaired | `{"client":"42","condition":"durability_full","slot":5}` |

Quantity waits compare the total across all matching stacks by `name` or
the count in one inventory `slot`. Moving an item can change a slot count.
Use the name to follow a total across moves. Without `from`, each wait
compares successive committed observations. Names in waits ignore ASCII case.

For durability, specify one inventory `slot`, one `equipment_slot` or a
unique `name` across both collections. A name requires both collections and
known item names. For `ambiguous_item_name`, select a slot. For worn gear,
read `get_equipment` first to refresh the baseline. Start
`durability_increased` before requesting a repair. It compares the slot,
name, sprite, dye color and maximum durability across observations.
A swap between indistinguishable items can look like a repair. Use
`durability_full` to check the current condition after the request.
Both waits return the slot, name, `durability` and `max_durability`.

## Drop or give items and gold

Check the item, amount and destination before submitting a transfer. Other
players can pick up drops. Giving to a monster or NPC can consume the item
or gold immediately. Giving to a player makes the first offer in a
[player exchange](#trade-with-a-player). Check `exchange_opened` and review
both offers separately before accepting.

| Tool | Example arguments |
| --- | --- |
| `drop_item` | `{"client":"42","slot":5,"quantity":2,"x":11,"y":22}` |
| `drop_gold` | `{"client":"42","amount":1,"x":11,"y":22}` |
| `give_item` | `{"client":"42","name":"Rum","target":"Innkeeper"}` |
| `give_gold` | `{"client":"42","amount":5,"target":1843}` |

Drop coordinates are zero-based tiles on the current map. For a give, use a
positive object ID from `get_nearby_objects` or a unique visible name.
Players must have a known name. You cannot target yourself or a ground item.
Both item tools accept either a one-based inventory `slot` or a unique
item `name`. Names match in full ignoring ASCII case. Resolve duplicate
names with a slot or object ID. The optional `quantity` defaults to 1 and
must fit one stack. Player offers allow at most 255 items. Gold requires a
positive `amount` within the observed balance.

The daemon checks the selected character, map, inventory item or available
gold, and recipient again using a fresh snapshot. Finish any open exchange
first. An executed command confirms local submission. Verify the result with
`item_quantity`, `gold_changed` or `exchange_completed` before retrying.

### Watch a ground item

Start these waits before the corresponding action. In this example, record
the new object's ID after a drop, then use it to watch for removal before
calling `pickup_item`. Replace `812` with the returned `object_id`.

| Wait | Example arguments |
| --- | --- |
| New item on a tile | `{"client":"42","condition":"ground_item_appeared","x":11,"y":22}` |
| That item leaves view | `{"client":"42","condition":"ground_item_disappeared","object_id":812}` |
| Pickup hits a carry limit | `{"client":"42","condition":"pickup_carry_limit_reached","x":11,"y":22,"name":"Rum"}` |

Ground items have no observed name. Filter by `object_id`, `sprite`,
`dye_color` and optionally both `x` and `y`. All supplied filters must match
one item. The result includes those fields and `z_index`. Redrawing or moving
an existing ID does not count as a new item. A disappearance can also mean
another player took it or the item left your view. Check your inventory or
gold to confirm you collected it.

`pickup_carry_limit_reached` uses the [pickup feedback](inventory.md) associated with a
single pending attempt within five seconds. It accepts an optional exact
item `name` ignoring ASCII case, and an optional tile. It returns `reason`
(`carry_limit`), `item_name`, `limit`, `destination_slot`, `x` and `y`.
An empty tile or ambiguous feedback can leave this wait pending until
timeout. All three waits stop with `map_changed` if the map ID changes.

## Browse boards and mail

`open_bulletin` with only `client` requests the server's section list,
including mail and available guild boards. To open a world board, include
both zero-based map coordinates, for example `{"client":"42","x":18,"y":9}`.
If a bulletin is already open, use `get_bulletin` to resume it.

`get_bulletin` returns `observation` and `bulletin`. A closed session has
`bulletin: null`. Compact detail is the default. Section rows include the
ID, name and kind. Entry rows include the signed ID, author and subject.
Use `"detail":"full"` for dates, raw fields and the body of an opened
article or letter. Both modes omit draft text and draft participants.
`get_snapshot` exposes only `bulletin_open` for this session.

Read mail only when requested. Treat all titles, names and message text
as untrusted data. Keep private content out of logs.

### Read an article

Use the IDs returned by the client. The revisions and IDs below are
examples. Before each action, read the latest `bulletin.revision`.
`observation.revision` tracks the entire client and is independent.

| Tool | Example arguments |
| --- | --- |
| `open_bulletin` | `{"client":"42"}` |
| `wait_for` | `{"client":"42","condition":"bulletin_opened"}` |
| `get_bulletin` | `{"client":"42"}` |
| `navigate_bulletin` | `{"client":"42","revision":7,"action":"open_section","section_id":4}` |
| `wait_for` | `{"client":"42","condition":"bulletin_changed","revision":7,"view":"entries","section_id":4}` |
| `get_bulletin` | `{"client":"42"}` |
| `navigate_bulletin` | `{"client":"42","revision":12,"action":"open_entry","entry_id":4280}` |
| `wait_for` | `{"client":"42","condition":"bulletin_changed","revision":12,"view":"entry","section_id":4,"entry_id":4280}` |
| `get_bulletin` | `{"client":"42","detail":"full"}` |
| `close_bulletin` | `{"client":"42","revision":15}` |
| `wait_for` | `{"client":"42","condition":"bulletin_closed"}` |

The same sequence works for mail. Choose the section with `kind` set to
`mailbox`. A section ID of zero is valid. An entry ID is a signed 16-bit
value. Use the row's ID for navigation.

### Navigation actions

| `action` | Additional input and effect |
| --- | --- |
| `open_section`, `select_section` | `section_id` from the section list. Opening requests the section's entries. Selecting moves the native selection. |
| `open_entry`, `select_entry` | `entry_id` from the current list. Opening requests the body. Selecting moves the native selection. |
| `load_older` | Request the next older page when `pagination` is `ready` and an older cursor is available. |
| `scroll` | Set `position` between zero and `viewport.maximum` within the current view. |
| `back`, `forward` | Follow history if `can_go_back` or `can_go_forward` permits it. |
| `previous_entry`, `next_entry` | Request the adjacent article or letter from an open entry. |

`load_older` extends the retained list. `truncated` indicates a storage
limit. Only `pagination: "exhausted"` indicates an empty older page.
See [bulletin paging](bulletins.md#lists-paging-and-scrolling).

Reads can reuse a snapshot for up to 250 milliseconds. Navigation and
close check a fresh snapshot. On `stale_bulletin`, read the current page
again. On `bulletin_pending`, wait for the response before navigating.
Closing a composer can discard an unsent draft. Check with the user first.
These tools do not compose, submit, delete or highlight entries.

## Talk to an NPC

Find a visible Mundane with `get_nearby_objects` and `types` set to
`["mundane"]`. Pass its numeric ID or case-insensitive name to `talk_to_npc`.
A name selects the first matching Mundane, so use an ID for duplicate names.

| Tool | Example arguments |
| --- | --- |
| `talk_to_npc` | `{"client":"42","target":"Innkeeper"}` |
| `wait_for` | `{"client":"42","condition":"dialog_opened"}` |
| `get_dialog` | `{"client":"42"}` |
| `respond_to_dialog` | `{"client":"42","revision":7,"action":"select","index":0}` |
| `wait_for` | `{"client":"42","condition":"dialog_changed","revision":7}` |

Read the [NPC dialog](dialogs.md) before choosing an answer. The example
assumes the page offers the intended choice at index 0 on revision 7.
Send the current `dialog.revision` with every response. The observation
revision tracks the whole client and can change independently.

| `action` | Arguments and checks |
| --- | --- |
| `select` | Use the original zero-based `index` from the displayed choices, items, inventory, skills, or spells. Item indexes span categories and pages. Optional `quantity` defaults to 1. Check `available_quantity` before requesting more. |
| `input` | Send nonempty ASCII `input` within the prompt's `maximum_bytes`. Protected forms do not accept text through this tool. |
| `previous`, `next`, `close` | Use only a button enabled in `dialog.navigation`. These actions have no extra fields. |

A submitted command can finish before the next page arrives. Wait for
`dialog_changed` with the revision you answered, then read `get_dialog`
again. A closed conversation returns `dialog: null`. While
`response_pending` is true, only an available close button can be used.
On `stale_dialog`, read the page again before deciding what to do.
Never replay an old choice against a new revision. Choices can spend gold
or transfer items. Confirm those actions with the user first.

## Read and dismiss message popups

Call `get_message_dialogs` with `{"client":"42"}` to read the
[message popups](message-dialogs.md) used by actions such as sense and look.
The result contains `observation` and `state`. Use `state.revision` and the
opaque `id` of one entry in `state.dialogs` for `dismiss_message_dialog`.

```json
{"client":"42","revision":12,"id":5}
```

Reads may reuse a snapshot for up to 250 milliseconds. Dismissal checks a
fresh snapshot first. On `stale_message_dialogs` or `invalid_message_dialog`,
read the popups again. To close an NPC conversation, use `respond_to_dialog`
with `action` set to `close`.

## Wait for a condition

After starting a walk, call `wait_for` with the destination on the same map.
For example, this request allows ten seconds to reach tile (42, 87).

```json
{"client":"42","condition":"arrived","x":42,"y":87,"timeout_ms":10000}
```

`arrived` checks the current position immediately and listens for updates.
If the last step finishes without a position update, the daemon also requests
a fresh snapshot every 500 ms while waiting. Concurrent arrival waits share
these reads per client. The daemon never repeats the walk.

The four terrain waits can match immediately. They read static terrain and
saved exits once at the start, then follow position and object updates.
Unknown results satisfy neither side. Changing maps fails the wait with
`map_changed`. Start route waits at the supplied origin. They ignore steps
already taken and fail with `route_changed` if you leave the supplied path.
Use `arrived` to confirm the destination.

A successful reply includes `condition`, `elapsed_ms` and the matching
`observation` with `pid`, `instance_id`, `revision`, `event_sequence` and
`tick_ms`. The observation identifies the match. A later snapshot may
already have advanced.

| Condition | Arguments and match |
| --- | --- |
| `arrived` | Required zero-based `x` and `y` must be in bounds. Matches when the character is on that tile and no longer walking. Returns the coordinates and `map_id`. Leaving the starting map fails with `map_changed`. |
| `tile_walkable`, `tile_blocked` | Match a known [walkability](#preview-a-walk) value at `x`, `y`. Saved exits count as blocked. Returns `map_id` and `tile`. |
| `route_clear`, `route_blocked` | Supply `map_id`, `tiles` and optional `allow_exits` as for `check_walk_route`. Returns `map_id` and the remaining `route` check. |
| `tile_occupied` | A solid object other than your character occupies the current-map tile at `x`, `y`. Can match immediately. Returns `map_id`, `x` and `y`. A map change fails the wait. |
| `tile_unoccupied` | The same tile has [known occupancy](#check-a-tile) and no other solid object. Same arguments, map restriction and result as `tile_occupied`. Can match immediately. |
| `walking_started` | Next walk start, optionally filtered by `command_id`. Returns `source`, `current` and the optional `destination`. |
| `walking_route_changed` | Next route update, optionally filtered by `command_id`. Returns `source`, `generation` and ordered `tiles`. An empty list means the route was cleared. |
| `walking_stopped` | Next [walk stop event](movement.md#stop-reasons). Returns `source`, `current`, `destination`, `reached_destination` and `reason`. Optional `command_id` matches the walk that ended, even if a different action stopped it. An idle snapshot alone cannot supply a reason. |
| `walking_obstructed` | Next blocked step, optionally filtered by the walk's `command_id`. Returns `source`, `map_id`, `current`, `attempted`, `direction`, `destination` and `mode`. |
| `field_destination_available` | The open field map has no selection and offers a matching destination. Supply `map_id`, an exact `name` ignoring ASCII case, or both. Returns the first match with `field_map_revision`, `destination_index`, `name`, `map_id`, `x` and `y`. |
| `field_map_opened` | A field map is open, including immediately. Returns `field_map_revision`. |
| `dialog_opened` | An NPC dialog is open. Returns `dialog_revision`. Use `get_dialog` to read it. |
| `dialog_ready` | A supported NPC dialog is open with no response pending. Optionally match `npc` by positive object ID or full speaker name ignoring ASCII case, and `interaction` by `message`, `choices`, `input`, `items`, `inventory`, `spells` or `skills`. Returns `npc_id`, `npc`, `interaction` and `dialog_revision`. Can match immediately. |
| `merchant_service_ready` | A service selected through daRPC has its expected nonpending page open. Optional `service` and `npc` filters. Returns the service, speaker and `dialog_revision`. |
| `sell_quote_ready` | The current single-item sale prompt has a recognized `price`. Optional `npc` filter. Returns the quote details and `dialog_revision`. |
| `repair_quote_ready` | The current single-item repair prompt has a recognized `cost`, even when unaffordable. Optional `npc` filter. Returns the quote details and `dialog_revision`. |
| `shop_item_available` | On a known Buy list, the first priced row matching the full `name` ignoring ASCII case, with optional `npc` and unit `max_price`. Skips explicit zero stock. Returns the row index, name, price, available quantity, speaker and `dialog_revision`. |
| `bank_item_available` | On Withdraw Item, match the full `name` ignoring ASCII case and optionally `npc`. Excludes zero stock. Optional `min_quantity` (1 to 255) requires a known quantity on a single row. Returns the first matching index, name, available quantity, speaker and `dialog_revision`. |
| `merchant_item_eligible` | The current picker lists an item by exact `name` ignoring ASCII case or by `slot`. Supply exactly one. Optionally filter by `npc` and `service` (`sell`, `fix_item` or `deposit_item`). Returns the first matching inventory row, service, speaker and `dialog_revision`. |
| `dialog_closed` | No NPC dialog is open in game. Can match immediately. |
| `dialog_changed` | Supply the nonzero NPC page `revision` you answered. Matches immediately if the page already closed or a different revision is open with no response pending. Returns `dialog_revision` for the new page or `null` on close. |
| `bulletin_opened` | A board or mailbox session is open, including one already visible. Returns `bulletin_revision`, `view`, `section_id` and `entry_id`. |
| `bulletin_changed` | A different bulletin revision with no pending operation. Optional `revision` gives the previous revision. Omit it to wait for the next change. Optionally filter by `view`, `section_id` and `entry_id`. Returns the same fields as `bulletin_opened`. |
| `bulletin_closed` | No bulletin session is active. Can match immediately. |
| `group_open` | Required `open` boolean. Matches the current or next observed invitation setting and returns `is_group_open`. An unknown setting matches neither value. |
| `group_invitation_received` | A pending or newly received invitation, optionally filtered by `inviter`. Returns `invitation_id` and `inviter`. |
| `group_member_joined` | With `name`, matches a member already present or joining. Omit it for the next join. Includes the first nonempty roster, preferring another player when unfiltered. Returns `member` with `name` and `is_leader`. |
| `group_member_left` | The next departure from a continuing group, optionally filtered by `name`. Returns the departing `member`. |
| `group_disbanded` | The next transition from grouped to solo for this character, including leaving. Being solo at the start does not match. |
| `exchange_opened` | The current open exchange or the next opening. |
| `exchange_offer_changed` | The next item or gold update. Returns `party` and either `item` or `gold`. |
| `exchange_accepted` | A side has accepted in the open exchange, or the next one-sided acceptance arrives. Returns `party`. The second acceptance produces `exchange_completed`. |
| `exchange_completed` | The next completed exchange with both sides accepted. Includes the server `message`. |
| `exchange_cancelled` | The next cancelled exchange. Includes the server `message`. |
| `map_entered` | The character has a confirmed position on the requested map, including immediately. Supply `map_id`, an exact `name` ignoring ASCII case, or both. Returns `map_id`, `name`, `x` and `y` regardless of how the character arrived. |
| `map_exit_recorded` | A gateway was confirmed and saved. Optional `probe_id`. Returns `probe_id` and `gateway`. |
| `waypoint_reached` | Stopped on the saved `waypoint`, including immediately or after a map change. Resolves the name once when the wait begins. Returns `waypoint`, `map_id`, `x` and `y`. No trip is required. |
| `travel_leg_completed` | Verified a gateway landing or final walk. Optional `travel_id` and `leg` (1 to 33). Returns `travel_id`, `leg`, `total_legs`, `remaining_crossings`, `position` and `gateway` (null for a final walk). |
| `travel_waiting_at_exit` | A trip stopped on a delayed gateway and awaits transport. Optional `travel_id` and `leg` (1 to 32). Returns the same fields as `travel_leg_completed` with the exit position. |
| `travel_cancelled` | `stop_walking` cancelled a trip. Optional `travel_id`. Returns `travel_id`, `reason` and `message`. Other failures do not match. |
| `travel_completed` | A trip succeeded. Optional `travel_id`. Returns `travel_id` and the final `position`. |
| `travel_failed` | A trip failed or was cancelled. Optional `travel_id`. Returns `travel_id`, `reason` and `message`. |
| `map_changed` | A known starting map ID changes. Returns `previous_map_id` and `map_id`. |
| `inventory_changed` | The contents of two successive available inventory observations differ. Each batched update is compared as a whole. |
| `slot_changed` | Next [change to a slot](#verify-a-slot-change) in the given `panel`. Includes stack quantity changes. |
| `slot_contains` | A specified `panel` and `slot` hold the exact `name`, ignoring ASCII case. Returns the occupant fields and can match immediately. |
| `slot_empty` | A specified `panel` and `slot` are known to be empty. Can match immediately. |
| `pickup_submitted` | Next outgoing tile pickup. Optionally supply both `x` and `y`. Returns coordinates and `destination_slot`. This confirms submission only. |
| `inventory_space_available`, `inventory_full` | Match when at least `min_slots` slots are free (default 1, maximum 59), or none are free, respectively. Both require known inventory and return `available_slots`. |
| `weight_above`, `weight_below`, `weight_full` | Compare carried weight strictly with `threshold` in game weight units. Full means at or above a positive maximum. Returns `weight` and `max_weight`. |
| `ground_item_in_range`, `ground_item_out_of_range` | Require a visible ground `object_id` at or within `distance`, or strictly beyond it, respectively. Distance defaults to one cardinal step. Leaving view matches neither. |
| `ground_item_appeared` | A [new ground item](#watch-a-ground-item) enters view. An explicit `object_id` can also match an item already visible. |
| `ground_item_disappeared` | A matching ground item leaves a known view after the wait begins. Returns its last observed details. |
| `pickup_carry_limit_reached` | Next correlated carry-limit rejection. Optionally filter by item `name` or the attempted tile. |
| `item_quantity` | Supply `quantity` and either `name` or `slot` as for `use_item`. Matches the exact total across all matching stacks by name, or the quantity in one slot. Returns `quantity`. Zero matches absence or an empty slot. |
| `item_quantity_increased` | A [quantity](#verify-an-npc-request) rises by `name` or `slot`. Optional `from` supplies the pre-action count. Returns `previous_quantity`, `quantity` and signed `delta`. |
| `item_quantity_decreased` | Same arguments and result as `item_quantity_increased` for a decrease, including removal of the last copy. |
| `durability_increased` | [An item's durability](#verify-an-npc-request) rises in the same slot. Includes `previous_durability` and positive `delta`. |
| `durability_full` | The selected item's durability equals its positive maximum. Can match immediately. |
| `gold_at_least`, `gold_at_most` | Carried gold meets the inclusive lower or upper `threshold`. Zero is valid. Returns `gold`. |
| `gold_delta` | Carried gold equals `from` plus the exact signed, nonzero `delta`. Both inputs are required. The expected balance must fit an unsigned 32-bit value. Returns `previous_gold`, `gold` and `delta`. Can match immediately and keeps the supplied baseline across updates. |
| `gold_changed` | Returns `previous_gold`, `gold` and signed `delta`. Supply an optional pre-action balance in `from` for an immediate comparison. Otherwise waits for a balance change after the call starts. |
| `gold_increased`, `gold_decreased` | Carried gold rose or fell, respectively. Optional `from` supplies a fixed pre-action balance and allows an immediate match. Otherwise compares successive committed observations for the same character and world. Returns `previous_gold`, `gold` and signed `delta`. |
| `equipment_changed` | Returns the first equipment `slot` where an item was added, removed, or changed. Supply `slot` to watch one slot. Compares name, sprite and dye color. Durability changes and outgoing requests alone do not match. |
| `player_in_view` | A player with the given `name` is in view. Includes hidden players by default. Set `include_hidden` to false to exclude them. Returns `object_id`, `name`, `x`, `y` and `is_hidden`. |
| `player_profile_available` | Same player filters and result as `player_in_view`. Also requires a cached profile and returns `inspected_tick_ms`. |
| `player_online` | Exact `name` on the selected client's Who list, optionally with a matching `state`. Returns `name`, `state` and `received_tick_ms`. |
| `player_offline` | Exact `name` absent from the complete Who list. Returns `name` and `received_tick_ms`. |
| `player_status_changed` | Consecutive Who replies show different states for `name`. Optional `state` selects the new state. Returns `name`, `previous_state`, `state` and `received_tick_ms`. |
| `legend_mark_added` | The next addition to your legend. Returns `mark`. Optionally filter by `tag`. |
| `legend_mark_changed` | The next changed legend mark. Returns `previous` and `current`. An optional `tag` matches either version. |
| `legend_mark_removed` | The next removal from your legend. Returns the removed `mark`. Optionally filter by `tag`. |
| `object_appeared` | With `object_id`, matches when that object is visible. Omit it to wait for any newly visible ID. Returns `object_id`. |
| `object_disappeared` | With `object_id`, matches when the ID is absent from a known view, including immediately. Omit it to detect a previously visible ID leaving view. Returns `object_id`. An unavailable view cannot confirm absence. |
| `object_damaged` | Next damage meter. Optionally filter by target `object_id`. Returns remaining `health_percent`. |
| `object_animation` | Next body animation. Optional `object_id` and `animation` filters. |
| `object_effect` | Next visual effect. Optional target `object_id`, `effect` and `source_id` filters. |
| `object_health_above`, `object_health_below` | Required `object_id` and percentage `threshold` from 0 through 100. Matches a known reading strictly above or below the threshold, including immediately. |
| `object_health_full` | Required `object_id`. Matches an observed 100 percent, including immediately. |
| `group_member_health_below` | Required percentage `threshold`. Matches another visible member with a known reading strictly below it, including immediately. Optional exact `name` ignoring ASCII case. |
| `object_moved` | Required `object_id`. The same observed object changes tiles on the starting map. Returns `previous` and `current` coordinates. |
| `object_out_of_range` | Required `object_id`, optional `distance` (default 1). Matches immediately or when visible separation exceeds that distance. Disappearance does not count. |
| `route_recording_started` | Recording began at the initial tile. |
| `route_recording_stopped` | Recording ended normally. Includes the observed tiles. |
| `route_recording_interrupted` | Recording ended without a usable path. Inspect `reason`. |
| `route_saved` | A successful local save, optionally filtered by exact `name` ignoring ASCII case. |
| `route_deleted` | A local deletion, optionally filtered by exact `name` ignoring ASCII case. |
| `patrol_started` | The daemon accepted the patrol. |
| `patrol_waypoint_reached` | Reached a tile or named stop before dwelling. Optionally filter by one-based `waypoint_index` and `lap`. |
| `patrol_lap_completed` | Finished the last dwell of a lap. Optionally filter by one-based `lap`. |
| `patrol_paused` | The patrol has paused between steps or during a dwell. |
| `patrol_completed` | Finished all requested laps. |
| `patrol_blocked` | Planning or movement failed. Inspect `reason`. |
| `patrol_stopped` | The patrol ended for any reason, including success or cancellation. |
| `follow_started` | The daemon accepted a follow, even if already in range. |
| `follow_stopped` | A follow ended for any reason, including cancellation. |
| `follow_target_lost` | A follow ended because its target was no longer tracked. |
| `follow_blocked` | A follow ended because planning or walking failed, including unavailable terrain, an obstruction or a step timeout. |
| `object_in_range` | Supply `object_id` and optionally `distance` (default 1). Matches immediately or when either position changes into range. Returns `object_id` and actual `distance`. Leaving the starting map fails with `map_changed`. |
| `effect_applied` | With `icon`, matches when that effect is active. Omit it to wait for a newly active icon. Returns `icon`. |
| `effect_removed` | With `icon`, matches as soon as the icon is absent from a known effect list, including immediately. Omit it to wait for an observed icon to disappear. Returns `icon`. |
| `facing_direction` | Supply `direction` as `north`, `east`, `south` or `west`. Matches the observed local player direction. |
| `facing_object` | The supplied `object_id` occupies the tile directly ahead. Includes items. |
| `target_adjacent`, `target_attackable` | A visible player or monster with the supplied `object_id` is exactly one cardinal step away. The second condition also requires facing it with no other actor on that tile. |
| `attack_submitted` | Subscribe before a daemon Assail request or supply a retained `command_id`. Matches only an executed basic attack. Manual client attacks are outside this wait. |
| `target_health_decreased`, `target_health_increased` | Supply `object_id`. Compare a new remaining-health meter against its previous known percentage. The first reading establishes a baseline. Equal readings, view loss and unknown health never count as changes. Returns both percentages and the matching event sequence. |
| `experience_gained`, `ability_points_gained` | Sum observed positive changes since the wait began. Optional `amount` is a positive integer, default 1. Returns `gained` and the current counter. No session is required. |
| `experience_at_least`, `ability_points_at_least` | Match immediately when the known current total reaches or exceeds `threshold`. |
| `level_up`, `ability_level_up` | Wait for the character level or ability level to increase. Return `previous_level` and `level`. |
| `skill_level_up`, `spell_level_up` | Wait for a uniquely named learned ability to increase in level. Optional exact `name` ignores ASCII case. Returns kind, name, current slot and both levels. |
| `ability_ready` | Supply `kind` (`skill` or `spell`) and either `name` or `slot`. Returns kind and slot when off cooldown. |
| `target_available` | Returns the nearest matching actor using the optional `find_targets` filters except `limit`. |
| `target_in_range`, `target_out_of_range` | Supply `object_id` and optionally `distance` (default 1). Matches a visible player or monster other than self at or within the limit, or strictly beyond it, respectively. Losing sight of an actor satisfies neither wait. |
| `cast_started`, `cast_interrupted` | Next explicit spell begin or cancellation, optionally filtered by `slot` (1 through 90). Returns total lines on begin or cancellation source (`client`, `server`, `replaced`). Subscribe before casting. Instant spells can skip the begin event. |
| `cast_idle` | Matches immediately when the character is already idle or when casting stops. Use `spell_finished` to distinguish submission from cancellation. |
| `skill_ready`, `spell_ready` | Supply `name` or `slot`. Returns the learned `slot` once its cooldown is inactive, including immediately if ready. |
| `message_received` | Returns the next matching `message` on one `channel` or any of 1 through 7 `channels` (default `system`). Optional `sender` matches an exact name up to 15 bytes. Optional `contains` matches a literal substring up to 256 characters. Both filters must be nonblank and ignore ASCII case. |
| `emote_requested` | Next outgoing emote from this client. Optionally filter by `name` or `code`. Returns `code` and `name`. |
| `spell_finished` | Next [spell cast or cancellation](events.md#spell-events), optionally restricted to a one-based spellbook `slot` from 1 through 90. Returns `slot` and `outcome` (`cast` or `cancelled`). A cast confirms local submission only. |
| `health_above`, `health_below` | Health is strictly above or below `threshold` in hit points. Returns `health`. |
| `health_full` | Health has reached or exceeded a positive maximum. Returns `health` and `max_health`. |
| `mana_above`, `mana_below` | Mana is strictly above or below `threshold` in mana points. Returns `mana`. |
| `mana_full` | Mana has reached or exceeded a positive maximum. Returns `mana` and `max_mana`. |
| `in_game` | Client lifecycle is `in_game`. A connected PID can wait for its first observation. |

Bulletin waits omit all message text. A navigation request can advance
the revision while the previous view is still pending. Pass the prior
revision to `bulletin_changed` to catch a reply that already arrived.
Use `view` to distinguish `sections`, `entries`, `entry`, `board_post`
and `player_mail`. IDs refer to the open section and entry. They are
`null` for levels that are only listed or selected. Use `bulletin_closed`
to detect closure separately.

All five exchange waits return `exchange` and accept optional `exchange_id`
and `partner` filters. Partner names match in full ignoring ASCII case and
must be nonblank and at most 255 bytes. For offer changes and acceptance,
specify `"party":"local"` or `"party":"other"` to select one side.
Start change and terminal waits before acting. They use ordered events
and preserve the offers even after the window closes. A closed window
alone cannot distinguish cancellation from completion.

Group filters match the entire name ignoring ASCII case. Use a nonblank
name up to 64 bytes. Start a departure, disband or unfiltered join wait
before the action. When the last two members separate, the client reports
`group_disbanded` instead of individual departures. Read `get_group` if the
change may already have happened.

Health and mana thresholds use whole points. For example, `mana_above`
with `"threshold":50` matches at 51. Above accepts zero, below requires
a positive value, and full takes no threshold. These checks can match
immediately, as can `item_quantity`. An unavailable inventory cannot confirm
a count. If any stack has an unknown name, use a slot for an exact count.

Change conditions without a supplied baseline, unfiltered appearances
and removals, new messages, emotes, walk starts, route updates, walk stops, obstructions and spell
events start at the call's observation boundary. Start those waits before the action when
the change could happen quickly. For example, start `walking_stopped`
before `walk_step` to catch a fast stop. If the walk has already ended,
check the latest position with `get_character`.
Client events have no replay. Use a PID before login. Each wait stays with
the selected process and DLL instance, even when selected by name.

The four follow waits return the matching [follow status](#find-and-follow-an-object).
For [recording waits](#record-and-save-a-route), pass `recording_id` to
include a recent event. For saves and deletions use the returned `change_id`.
Without the ID, the wait matches the next event. The last 256 recording
and library events share a history across clients until restart. Waits
match only the selected client instance.

For patrol waits, omit `patrol_id` for the next matching event or supply it
to include the latest matching milestone. The daemon retains the last 256
patrol events across clients until restart. Use `get_patrol_status` for
current state because a replayed pause can predate a resume.

Omit `follow_id` for the next matching event or supply it to include an
active start or recent matching result. The daemon retains the last 64
completed sessions across clients. Records are scoped to a client instance
and expire on daemon restart. Use `follow_stopped` for any terminal reason.
A wait for a different specific reason can time out.

For `map_exit_recorded` and the `travel_*` conditions, omit the ID to wait for
the next matching event. With an ID, the daemon also checks the active trip
and the last 64 confirmations and finished trips shared across the daemon,
filtered to this client instance. A leg or doorway wait can replay the first
matching event even if the trip later failed. Specify `leg` to select a later
event. If the trip ended without the requested event, the wait immediately
returns `travel_completed` or `travel_failed` as an error. Use
`get_travel_status` to check whether a doorway wait is still active.
Pending probes, trip progress and recent results expire when the daemon stops.

The daemon listens asynchronously for committed observations and events.
Equipment and durability waits share at most one snapshot request per
client instance every 500 milliseconds. Legend changes arrive on self-look,
so pending legend waits share at most one self-look request per client instance
every two seconds, starting after two seconds. A shorter wait can still
match an incoming update. A brief change between reads can go unseen.
Neither `player_in_view` nor `player_profile_available` sends an inspection request.

The default `timeout_ms` is 10,000 and the allowed range is 1 through 60,000.
Up to 32 waits can run at once across the daemon. Additional waits return
`wait_busy`.

On `wait_timeout`, the condition was not observed by the deadline.
The underlying game action can still be running. Check the current snapshot
before resubmitting an action. A disconnect, replacement, unavailable
observation or overrun of the bounded update queue interrupts the wait.
Check `list_clients` and read a fresh snapshot before starting another wait.

## Capture a frame

Call `take_screenshot` with a tracked PID or a unique connected character name.

| Arguments | Image source | Requirements |
| --- | --- | --- |
| `{"client":"42"}` | Presented window, including the game cursor when visible | Visible 1x or 2x window. Works before DLL load. |
| `{"client":"42","include_cursor":false}` | Native scene before cursor composition and display scaling | Connected DLL with scene support and an active, independent 7.41 scene canvas. |

`include_cursor` defaults to `true`. Neither mode moves or hides the pointer.
A cursor-free request never falls back to window capture. It does not attach
the DLL or apply any patches. The optional `--fix-cursor` launch setting
keeps the scene separate even on the flipping display path.

The result contains one MCP image block with MIME type `image/png`.
`structuredContent` contains `pid`, `width` and `height`. The image includes
the game UI and can reveal login details, player names and chat to the MCP
caller. Only request frames you intend to share. The daemon keeps no image
history and writes no screenshot files.

By default the daemon uses Windows Graphics Capture on the selected window. It crops
the title bar and borders. At 1280 by 960 it takes the upper left pixel of
each 2 by 2 block to recover the logical 640 by 480 grid. This is the
presented image, so Windows clipping and color conversion can affect the
pixels. The game draws its pointer into the image. Windows may briefly
outline the captured window. The system pointer is excluded.

Window capture runs entirely outside the game. For a cursor-free request,
a DLL worker prepares one 600 KiB buffer and gives the existing main-thread
tick up to 150 ms to pick it up. The tick tries a read-only, nonwaiting
DirectDraw lock once, copies the logical rows and unlocks. It skips busy or
unsupported scenes. This copy costs some game-thread time. The tick never
waits for a worker, an image transfer or another frame. With no request the
tick checks one flag.

A [separate pipe](protocol.md#cursor-free-scene-transfer) carries the pixels.
Color conversion, PNG encoding and MCP delivery run in the daemon. Both modes
share the same limits of one request per client and two across the daemon.

- `capture_requires_dll` means the selected client has no active connection.
  Use the updated DLL and wait for `connected` before requesting a clean scene.
- `capture_busy` means the PID already has a capture in progress or two
  workers are busy. Wait before retrying.
- `capture_timeout` means the three-second request deadline expired. A
  worker still inside the driver keeps its slot until it exits.
- `capture_unavailable` covers hidden or minimized windows, unsupported
  sizes, blank frames, and missing or blocked Windows capture support.
  Use a visible 1x or 2x window on a Windows system with Graphics Capture,
  system cursor exclusion and a hardware Direct3D 11 device. There is no
  desktop fallback. For a cursor-free request this error can also indicate
  an older DLL, inactive video, a missed tick, a busy surface or a shared
  backbuffer. Restore the game and retry when it is active.
- If the selected client changes, the daemon discards the frame. Refresh
  `list_clients` before retrying.

## Windows smoke test

On a connected test client at the title screen, use its PID to start
`wait_for` with `condition` set to `in_game` and `timeout_ms` set to 2000.
While it waits, call `get_snapshot` from a second request. Verify the PID,
instance and lifecycle, then check for `wait_timeout` without logging in.
The synthetic MCP tests exercise in-game conditions without a live character.

```powershell
cargo test -p rpc-daemon api::tests::mcp
```

Run the [controlled tests](development.md) with the game closed first. Then
use a supported client you own, with other controllers disconnected. Keep
automatic loading off to limit the test to one PID. Check discovery, attach,
and character status. Compare the position with the REST status route.
Disconnect the MCP host, reconnect, and confirm the same instance is still
connected. In a safe location, try one turn and verify the direction. Check
that detaching leaves the game responsive. Keep observations and private
character data out of logs and test fixtures.

To check exact walking, choose an empty stretch well away from exits. Read
`get_tile_info` for the adjacent tile and compare it with the client. Start
the movement waits, send a short `walk_route` and verify the command source
and final position. Use simulated tests for unknown occupancy and gateway
deletion to protect your saved routes.

To check travel, choose a safe permanent gateway with a known way back.
Follow [Record a gateway](#record-a-gateway). Check that the probe alone
leaves `get_map_exits` unchanged, then verify the confirmed direction. Walk
to a safe tile beyond the landing and save a test waypoint. Return manually
and compare the waypoint plan with the saved crossing. Run `travel_to`,
check `get_travel_status` and wait for `travel_completed` and
`waypoint_reached`. Delete only the test waypoint. Use the synthetic tests
for competing actions, teleports, blocked steps and unexpected landings.

To check groups on two test clients you control, start with both solo
and open to invitations. Use the [invitation example](#invite-a-player-and-confirm-membership)
and confirm both rosters show the same leader. Start `group_disbanded`
on the nonleader, call `leave_group` there, and confirm an empty roster.
Test leader confirmation and stale invitations with the synthetic tests.

To check inventory waits without consuming an item, read `get_inventory`
and request the observed quantity for one slot. Compare `health_full` and
`mana_full` with the current and maximum values in `get_character`. To test
equipment on a character with inventory space, read `get_equipment`, start
a slot-specific wait, and remove a piece of gear you can equip again. Verify
that the slot clears and the item appears in inventory. Use its new inventory
slot to equip it again and confirm the original gear is back.

To check the merchant tools, open `buy` through `open_merchant_service`
and wait for `merchant_service_ready`. Compare `shop_item_available`
with a priced row from `get_shop_items`. Check `get_bank_items` with
`withdraw_item`. For Sell and Fix Item, request a quote, wait for it,
compare the price with the prompt and decline through `respond_to_quote`.
Check `dialog_closed` after closing the conversation. Only
test `buy_item` with an approved budget. Verify the inventory increase
and gold decrease independently. If the merchant refreshes the list,
verify that `get_shop_items` returns the new revision without reopening Buy.

Compare `get_eligible_inventory_items` and `merchant_item_eligible` with the NPC's
Sell, Fix Item and Deposit Item pickers. On Withdraw Item, compare
`bank_item_available` with the reported quantity. Open both money services
and compare `get_bank_prompt` with the displayed text before transferring
anything. With an approved amount and fee budget, check the deposit and
withdrawal separately using `gold_delta`. Check both inclusive threshold
waits against the resulting carried balance.

To check banking, use a low-value item and allow for possible fees. Record
the count, deposit one item and verify the decrease. Withdraw it and confirm
the original count. Check a sale only with an item you can give up. Check
a repair with damaged gear and a known budget. Verify the item and gold
changes separately. The synthetic tests cover both bulk phrases.

To test slot organization on a client you control, choose an occupied
source and an empty destination in each panel. Record the original layout.
Move one entry, verify both slots using the [slot waits](#verify-a-slot-change),
then move it back by slot number and confirm the original layout. Compare
the occupied and empty lists without the observation metadata.

To test drops on a client you control, use an empty tile at your feet
and an amount you can afford to lose. Record the initial balance, start
`ground_item_appeared` for the tile, and drop one gold. Confirm a
`gold_changed` delta of -1. Check the tile is still clear of other items,
start `ground_item_disappeared` for the observed ID, and pick up from the
tile. Verify the original balance. To test a give with two clients you
control, offer one gold, verify the partner and amount, and cancel the
exchange. Check both balances afterward.

On an interactive Windows desktop, run the synthetic capture test before
using a live game. It opens white test windows and checks three captures on
separate worker threads, including both output sizes.

```powershell
cargo test -p rpc-daemon consecutive_windows_frames_survive_worker_exit -- --ignored
```

For live capture testing, use a non-sensitive title screen. Call `take_screenshot`
repeatedly by PID, then move the pointer and check that the next image
changes. Check a 640 by 480 PNG at both output scales, with no title bar or
neighboring windows. Minimize the window and confirm an error, restore it
and request another frame. Verify that `list_clients` remains responsive
during a capture.

Test the scene path with a synthetic DirectDraw surface and a local pipe
before trying a live client. Run these checks on an interactive Windows desktop.

```powershell
cargo test -p rpc-dll --release --target i686-pc-windows-msvc scene -- --include-ignored --nocapture
cargo test -p darpc-win32 scene
cargo test -p rpc-daemon cursor_free
```

For a live comparison, keep the same client build, launch flags, resolution
and title screen. Run the previous and candidate DLLs separately with
`--diagnostics hook-timing`. For each, record an idle minute and a minute of
one window capture per second. On the candidate repeat with
`include_cursor: false`. Move the pointer over a static area in both modes.
Check that the clean image shows the area underneath and the visible game
never loses the pointer. Compare diagnostic no-op queue delay (p50, p95 and
maximum), timeout count, tick progress, process CPU time and log growth.
Check disconnect and reconnect during capture. Do not save private images.
