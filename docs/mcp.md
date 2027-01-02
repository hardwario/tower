# MCP server

TOWER Playground serves the **Model Context Protocol** (MCP) on this computer, so an AI assistant
such as Claude Code can read the radio network and drive it the way a person does in the app:
list the nodes and their values, pair a node, switch a relay, rename or remove a node, run a
node's shell command, flash a board. It is also what automated tests drive the app through.

The server runs inside the app, next to its service (`tower-hub`): one app per data folder holds
the dongle, so a client talks to the running app and nothing else. While the app is closed there
is no server. The tools are a thin layer over the service's own methods, the ones the app's
pages call, so they check what the pages check.

## Turning it on

Off by default. On the app's **Connect** page, *AI assistants* has two switches: one lets assistants on this
computer connect, the other lets them change things too. Below them is what to paste into Claude Code, or the
address and the token for another client.

They are keys of `settings.json` in the app's data folder (shared with the `tower` CLI), for a computer that is
set up by a script:

| OS | Data folder |
|---|---|
| macOS | `~/Library/Application Support/com.hardwario.tower` |
| Linux | `~/.local/share/com.hardwario.tower` (`$XDG_DATA_HOME` when set) |
| Windows | `%LOCALAPPDATA%\com.hardwario.tower` (a portable install: `data` next to the executable) |

The simulated mode (`--simulate` or `TOWER_SIMULATE=1`: no hardware, a fake dongle under the real
gateway and broker) keeps its own `settings.json` in `simulated/` under it, and `TOWER_DATA_DIR`
moves the whole folder (a test's own folder, for example).

Quit the app, then set the keys of `api` (the app writes the file at its first start; keys it
does not know are kept):

```json
{
  "api": {
    "enabled": true,
    "port": 8181,
    "allow_control": true,
    "token": "..."
  }
}
```

| Key | Default | Meaning |
|---|---|---|
| `enabled` | `false` | The server runs while the app runs |
| `port` | `8181` | Its TCP port |
| `allow_control` | `false` | The tools that change anything (below) are listed and may be called |
| `token` | generated | What every request must carry: 48 hex characters, made at the first start and kept; at least 16 characters if you set your own |

The server listens at `http://127.0.0.1:8181/mcp` (IPv4 only: a client that
resolves `localhost` to `::1` first needs the address). A port that is taken is said on the Connect page and in the app's log (`logs/` in the data
folder), and the app goes on without the server. It follows the settings at once: it stops, or starts again on
the new port.

It binds 127.0.0.1 only while it speaks plain HTTP: on a network the token and every answer could
be read and changed on the way. Remote clients reach it through an encrypted tunnel (below); a
network listener comes back together with HTTPS (T46).

## Connecting a client

Every request carries the token, which the app makes at its first start. The Connect page copies this line with
the token in it. Claude Code:

```sh
claude mcp add --transport http tower http://127.0.0.1:8181/mcp --header "Authorization: Bearer <token>"
```

From another computer, tunnel the port over SSH (the app's computer runs an SSH server) and use
the same URL there:

```sh
ssh -N -L 8181:127.0.0.1:8181 <user>@<host>
```

The same goes for a client in a container, a VM or WSL2 on this computer: its 127.0.0.1 is not
this computer's, so it needs the host's network or a tunnel.

Any other client: a Streamable HTTP MCP server at that URL, with the header `Authorization:
Bearer <token>`. A client is told the tools when it connects; after `allow_control` changes,
reconnect it (in Claude Code, `/mcp`).

Checking the server without an AI, with the MCP Inspector:

```sh
npx @modelcontextprotocol/inspector --cli http://127.0.0.1:8181/mcp --transport http --method tools/list \
  --header "Authorization: Bearer <token>"
```

The token is a password: whoever has it can use every tool the server lists. `settings.json`
holds it in plain text (as it holds the broker's passwords), so take it out before you share the
file, in a bug report for example. *New token* on the Connect page replaces it, and every client needs the new
one.

Clients that only start a local program over stdio (Claude Desktop) are not supported yet: they
need a small forwarder to the running app, as tower-bridge's `--mcp-stdio`.

## Access

A request must pass all three, the token never alone:

| What a request needs | Refused with |
|---|---|
| `Authorization: Bearer <token>` | 401 (and `WWW-Authenticate: Bearer`), without one or with a wrong one |
| A `Host` that is a loopback name (`127.0.0.1`, `localhost`) | 403 |
| No `Origin`, or a page served by this computer (http or https on a loopback name) | 403 |

The token is the lock: any program on the computer can reach a loopback port, and the read tools
alone show the network, its MQTT traffic and the gateway's log. The other two keep a web page
out even when the token has leaked: a page of another site reaches the port through your browser,
by a request across origins or through a name that resolves to 127.0.0.1 (DNS rebinding), and
both are refused before the token is looked at.

The token and `allow_control` are read at every request; turning the server on or off and the
port take effect when the app saves its settings (the server starts again) or at its
next start. The MCP client asks its user before a tool call unless they allowed the tool; the
tools that change anything are marked so (`readOnlyHint: false`, `openWorldHint: true`, and
`destructiveHint` on those that remove, reset, reboot or flash).

## Tools

Name a node by its address (`0x0000ab12`, or the 8 hex digits alone) or its name, in either Unicode form and, when no name matches exactly, in another case if only one node's does. Values carry the units of the
property tables (`tower_protocol::props`); times are the computer's local time. A tool's result
is JSON (`structuredContent`, and the same as text); a failure is a tool error with the reason.
While the app does not see the network (no gateway runs, or the MQTT link is down), an answer
that comes from it carries a `network` note saying why, and a failure says it too, so an empty
node list is not taken for an empty network.
Arguments are checked against the tool's schema: an unknown one or one of the wrong type is
refused, and an integer out of its bounds is clamped into them (a wait, a window, a limit) or,
where no value near it means the same, refused (an MQTT QoS of 2).

Always listed:

| Tool | What it answers |
|---|---|
| `get_app_status` | The app and its version, the data folder, whether the network is simulated, the gateway mode, the gateway's state (while it is `asking`: the Radio Dongles plugged in, to choose from), the MQTT link and broker, the API server, whether control is allowed |
| `get_gateway` | Each fact once: the app's gateway state (with its port and USB serial number), the dongle (address, firmware and version, its session, which changes at every restart, and whether its firmware matches this app), the bridge (`online`, `degraded` without its dongle, or `offline`, and its counters in `gateway/stats`, from its own start, not the dongle's: uptime, uplinks, the commands waiting for all nodes; `get_node` has one node's), the radio's ambient RSSI and channel, the pairing window (and the last join's address) |
| `list_nodes` | Every node: address, name, kind, sleeping or listening, last heard (also a node heard before the app started, dated by the bridge's `last_seen`), its `health` (`good`, `late` after two heartbeats without a word, `lost` after four, `unknown`), RSSI, uplinks, queued commands, latest values with units and its settings apart; a node that was not heard since the gateway started says so (`heard`), and its values are the last ones from the history, each with its time |
| `get_node` | One node: its values and settings with their times, the commands waiting for it (`queue`, as `nodes/{addr}/queue` has them) and the last five shell lines that ended (`recent_shell`: the line, the output joined, or the bridge's error), its kind's property table (type, range, unit, default, settable) |
| `get_history` | What one property of a node was over the last hours (`hours`, 24 by default), from the history the app keeps: of a value, the mean, the least and the greatest of each stretch of that time (`points`, 48 by default); of an event, when it happened. `radio/signal` is how strong the gateway heard the node |
| `list_rules` | The app's [rules](rules.md), each as `save_rule` takes it, the names of the nodes they are about, and the last lines of what they did |
| `get_mqtt_log` | The MQTT explorer's feed, filtered by a topic's text (and without one, `exclude`: the ambient RSSI is about two messages a second): the newest, or paged forward from `after`, every message once, with `more` while others follow; a message's `direction` is `to_gateway`, `from_gateway` or `other` (any other topic), and `ours` says the app sent it |
| `get_gateway_log` | A local gateway's last log lines: the bridge's and the dongle's own |
| `list_devices` | The TOWER boards on USB, the gateway's marked (none in the simulated mode, which leaves the boards on USB alone: there `describe_device`, `reset_device`, `flash_firmware` and `pair_by_cable` are refused) |
| `describe_device` | What the board on a free port runs (firmware, role, pairing); a board without TOWER firmware of this version says so. While the app works on the board (a flash), it answers what it does and since when |
| `list_firmware` | The images of the app's matched firmware set (name, board, size, local time) |
| `get_settings` | The app's settings as `settings.json` holds them, the token and the passwords hidden, and the ones `update_settings` may change |

Listed only with `allow_control`:

| Tool | What it does |
|---|---|
| `start_pairing` | Opens the pairing window and answers at once (or with the join, if it came within 2 s), saying what to do next (ask the user to start pairing on the node; nothing in the simulated mode, where a node joins by itself); `get_gateway` then shows the joined node's address. Neither holds the name: the gateway names a new node (`button:0` style) when it confirms the join, a few seconds later. Its values come with its first report, a listening node's on US 915 after it has found the gateway's hop schedule (up to 24 s); `get_node` shows both |
| `cancel_pairing` | Closes the window; `cancelled` is false when none was open |
| `pair_by_cable` | Pairs the node on a USB port by its cable (a Core Module; a Radio Dongle is refused as the wrong board) and answers its address at once. The node is heard only once it has rebooted and introduced itself: a sleeping node within seconds, a listening node on US 915 after it has found the gateway's hop schedule (up to 24 s). An unnamed node gets its name then (`button:0` style), so it is not in the answer: `get_node` shows it later |
| `set_property` | Sets a control or a setting, checked against the kind's table (the property exists and can be set over the radio, the value is in range) and refused while the gateway's serial link is down, then publishes `nodes/{addr}/set/{prop}`; waits for the node's confirming report, the first live report of the value after the set (by default 5 s for a listening node, none for a sleeping one, which takes it after its next uplink), and says whether it came; an unconfirmed set of a sleeping node says how it travels (the node takes it after its next uplink; the gateway holds two commands per node, more wait in the app; a newer set of the same property replaces it), and `get_node`'s `queued` counts what waits |
| `save_rule` | Keeps a [rule](rules.md), a new one or in the place of the one with its `id`, checked against what the nodes have and take; the app runs it while it is open, with the assistant or without |
| `run_rule`, `delete_rule` | Does what a rule does, now, also when it is turned off; deletes one |
| `rename_node`, `remove_node` | The gateway's `node_rename`, `node_remove`; a rename answers once the app shows the new name. A name is stored in Unicode NFC, and one that differs from another node's only in case or form is refused, naming the other |
| `renew_node_key` | The gateway's `node_key_renew`: a new link key over the radio. It answers when the gateway has the request; `get_node`'s `key_being_replaced` turns false when the node has the new key |
| `reboot_gateway` | Restarts the dongle (its queue for sleeping nodes is lost); `get_gateway` shows it back with a new session within about 5 s |
| `reset_device` | Resets the board on a USB port |
| `flash_firmware` | Writes an image of the set onto a board, answering when it runs, after one to two minutes (a client that gives up first should not flash again: `describe_device` says the flash still runs). Only onto the board it is for (`radio_gateway` onto a Radio Dongle, every other onto a Core Module); another is refused as the wrong board. On the gateway's own dongle the gateway stops for that time and goes on by itself, with its nodes still paired; it is refused while a node is being paired. An image not in the set is refused with the set's names |
| `node_shell` | Runs one line in a node's shell (at most 56 bytes) and answers its output and whether the command worked there (`ok`, and if not the `error`, its `code` one of `not_found`, `bad_argument`, `storage`, `denied`, `busy`, `failed`); a sleeping node runs it at its next uplink, so a line unanswered within `wait_s` (30 s by default) is answered pending with its `id`, stays queued, and its output comes later, in `get_node`'s `recent_shell`; a full queue on the gateway (2 commands per node, 4 in all) is refused in those words |
| `mqtt_publish` | Publishes a message on the app's broker, as the MQTT explorer's form |
| `update_settings` | Changes some of the app's settings, given nested as `get_settings` shows them (`{"theme": "dark", "notifications": {"pairing": false}}`), checked and saved as the app saves them; answers what changed and what the app adjusted into range. Everything applies at once: a new `gateway.*` or `prefix` stops the gateway and starts it again within seconds, so it is refused while a node is being paired |

`gateway.dongle` is the USB serial number of the Radio Dongle the gateway runs on, whenever it is
plugged in and in any socket (`usb_serial` in `list_devices`); `null` chooses none, and the app
asks the user. A new one is checked first, which takes up to some seconds: it has to be plugged in
and to answer as this app's gateway firmware. Otherwise the call is refused with the reason,
nothing is saved, and the gateway runs on where it was.

`update_settings` changes theme, language, `gateway.mode`, `gateway.dongle`,
`gateway.reset_on_attach`, `prefix`, `retention_days`, `mqtt_log_size`, `notifications.*`
and `check_for_updates`, nothing else: never the API's settings, the embedded
broker's, or the remote broker's host, port, login and TLS, so a client can neither widen its own
access nor point the app, and its stored login, at a broker of its choosing (a request naming one
is refused whole). It saves over the settings it read; when you saved yours meanwhile, it merges
its change into them, never puts yours back. The settings of a node (`heartbeat`, `sample-period`)
are `set_property`'s.

Not there yet: identifying a node (no such command in the MQTT API or the firmware), a node's
battery (no property publishes it), and the tools that drive the simulation (its scenario,
faults).

## Protocol

- Versions: `2026-07-28` (stateless: `_meta` in every request, `server/discover`, the
  `MCP-Protocol-Version`, `Mcp-Method` and `Mcp-Name` headers checked against the body) and the
  older `initialize` handshake (`2025-11-25`, `2025-06-18`, `2025-03-26`, `2024-11-05`).
- `POST /mcp` only, one JSON answer per request (no event stream: `GET` answers 405); a
  notification answers 202. Batches of the older versions, up to 32 messages. Bodies up to
  256 KiB.
- A tool that is not listed (control without `allow_control`) answers the same error as an
  unknown name (`-32602`).
- When the app quits, a call still waiting for the service (a shell line, a set's confirmation)
  answers the tool error "the service stopped"; the server gives such answers at most 500 ms to
  reach their clients, then closes.

## Code and tests

Three layers in `crates/hub`, each using only the one below it (the server's start is the one
place that puts them together):

- `src/api/`: the HTTP server (axum on a runtime of its own thread, owned by the service's hub
  thread, which starts, restarts and stops it with the settings), the access policy, the body
  limit, every tool call on the blocking pool. Lifted from tower-bridge's `api/security.rs`.
- `src/mcp/`: JSON-RPC and both protocol eras, without I/O; it sees the tools through a trait.
  Lifted from tower-bridge's `api/mcp.rs`.
- `src/mcp/tools/`: the tools, which reach the service only through its `ServiceHandle` and the
  crate's public types, as the app does. A tool is one variant of `Tool`: its definition, the
  reading of its typed arguments and its run are exhaustive matches; its answer is a view of the
  state, its failure a `ToolError`.

`crates/hub/tests/mcp.rs` runs the whole path over HTTP against the simulated network: the
handshake of both eras, every read tool, pair a node, read its temperature, switch the relay,
run a shell line, rename, remove; the control switch; the settings tools and their allowlist;
the server following the settings; the access policy; a waiting call answered by the app's
stop. The server's own stop (it never waits for a tool call) is tested in `src/api/server.rs`.
