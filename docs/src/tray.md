# Windows tray and client launcher

Keep the five runtime files together and open `darpc-tray.exe` as your usual
Windows user. The tray window can start Dark Ages, show how many game clients
are connected, and give a trusted app the address of the local
[Model Context Protocol server](mcp.md).

## First launch

1. Select **Browse** under **Dark Ages** and choose the supported
   `Darkages.exe`. Leave the Maps folder and game server blank for automatic
   map discovery and the game's normal server.
2. Select **Launch Client**. This saves the settings, starts the local MCP
   server if necessary and asks it to launch the game. The [loader](loader.md)
   applies its normal startup fix. **Skip intro video** is on by default.
3. Sign in directly in the game. **MCP ready** means that the server answered
   a `list_clients` request. The count includes only connected game processes.
   A connected client can still be at the login screen.

**Start MCP** runs the server without launching a game. Opening the tray alone
checks for an existing server. It does not start one or automatically load the
DLL into other games. Any local program with access to the server can read game
state and request actions. Use it only on a trusted machine.

## Connect an MCP app

Select **Copy MCP URL** and paste `http://127.0.0.1:2626/mcp` into a Streamable
HTTP connection on the same Windows machine. In Parallels this address is
local to Windows. Ask the app to list clients, then choose one PID and ask
for its current status. Review each requested action.

The icon turns green when MCP is ready. Left-click it to reopen the window.
Right-click for **Launch Client**, **Show settings**, **Copy MCP URL** or
**Quit daRPC**. Closing the window keeps the tray running.

## Settings and shutdown

- **Maps folder** applies when the tray next starts a server. Choose an
  existing directory or leave it blank. An external daemon keeps its own paths.
- **Game server** accepts a hostname or IPv4 address with an optional port.
  The default override port is 2610. Use only a server you trust.
- **Fix cursor flicker (experimental)** enables [single-frame cursor drawing](loader.md#testing-the-cursor-fix) for new launches. It starts unchecked.
- Other switches control the title notice, multiple clients, ground items
  while holding Alt and exchange alerts. See [launch options](loader.md)
  for their effects. Only the options supported by the daemon are sent.
- **Save settings**, **Start MCP** and **Launch Client** store preferences in
  `%LOCALAPPDATA%\daRPC\tray.json`. The tray never asks for game credentials.
- **Stop MCP** and **Quit** close the standard input of a server the tray
  started. That stops its REST and event interfaces too. Games remain open.
  **External server** means another program owns the daemon. Quit leaves it running.

If an existing daemon has MCP disabled, restart it with `--mcp` or close it
and use **Start MCP**. If a launch fails, check the game path, matching build
and release files. Check for an existing game before retrying a timeout.
