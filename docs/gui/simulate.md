# The simulation

TOWER Playground can run on a simulated Radio Dongle instead of a real one: the app, the real
gateway engine and the embedded broker all run, only the dongle and its nodes are played by
`tower_hub::simulate`. It serves the demo, development without hardware and the app's
tests in CI. A simulated app keeps its data in a folder of its own (`<data>/simulated/`) and may
run next to the installed app.

## Starting it

| How | What it plays |
|---|---|
| **Try the demo** on the Dashboard while no board is plugged in, `--simulate`, `TOWER_SIMULATE=1` | The demo: a small home of seven nodes ([`demo.yaml`](../../gui/simulate/demo.yaml), built into the app) |
| `--simulate=<file>`, `TOWER_SIMULATE=<file>` | The scenario in the file |

```bash
TOWER_SIMULATE=gui/simulate/faults.yaml just gui dev
```

The button starts the app again (`simulate` in `gui/src-tauri/src/commands.rs`), and *End the demo* in the banner does
the same without it.

A file that does not load (a typo, an unknown kind, an address taken twice) stops the app before
its window opens: the reason goes to stderr, with the line for a YAML file, and the exit code is
2.

## The scenario file

A file whose name ends in `.json` is read as JSON, any other as YAML. Every object takes only the
fields below, so a misspelt field is an error. Examples are in [`gui/simulate/`](../../gui/simulate).

```yaml
pace: demo                 # demo (default), fast, or {sleeping_period_ms: 2000, ...}
past_hours: 24             # made-up history before the start; default 0
nodes:
  - kind: climate          # a kind of the property tables: actuator, button, climate, motion, thermostat
    count: 3               # default 1
    name: Kitchen          # with a count: "Kitchen 1", "Kitchen 2", ...; none: unnamed
    addr: "0x51570201"     # default: the first free from 0x51570101; with a count, consecutive
    rssi: -70              # default: random between -55 and -84
    period_s: 30           # default: the pace's period for the kind's class
    values: {setpoint: 21.5, mode: auto}
    offline: false
schedule:                  # seconds from the start (or from a `load`)
  - {at_s: 20, do: offline, node: "0x51570201"}
  - {at_s: 40, do: disconnect, for_s: 5}
```

With `past_hours` the history begins anew with every start of the app: each measured value every 5 minutes, on a curve
of a day that ends at the value the node starts with, its signal, when its relays were on, and the presses and motions
of the day (`crates/hub/src/past.rs`). The demo has a day of it, so its charts are not empty.

A custom `pace` names only what differs from `demo`: `sleeping_period_ms`,
`listening_period_ms`, `join_after_ms` (a pairing window's join), `listening_delivery_ms` (a
downlink to a listening node), `ambient_every_ms` (the channel's noise), `stagger_ms` (between
the nodes' first uplinks).

Addresses are written as in the MQTT API (`0x` and eight hex digits). Values take the names and
units of the MQTT API's `set` (`21.5`, `true`, `"auto"`). A node's class (sleeping or listening)
follows from its kind.

## The commands

A command changes the network while it runs. The same object is an entry of a scenario's
`schedule` (with its `at_s`) and the argument of `ServiceHandle::simulate`; the answer is `null`
unless the table says otherwise.

| `do` | Fields | What it does |
|---|---|---|
| `load` | `scenario` (a scenario object, not a path) | Replaces the nodes, the pace and the schedule; the dongle reboots. Not in a schedule. |
| `add_node` | as an entry of `nodes` | Adds the nodes; answers `{"nodes": ["0x51570101", ...]}` |
| `remove_node` | `node` | Removes the node from the dongle's registry |
| `set` | `node`, `prop`, `value` | A new value, reported at once; for an event (`button`, `motion`), the event |
| `rssi` | `node`, `rssi` | The node's signal from now on |
| `offline`, `online` | `node` | An offline node sends nothing and takes no downlink |
| `disconnect` | `for_s` (optional) | The serial link drops, until `reconnect` or `for_s` seconds |
| `reconnect` | | The serial link is back |
| `pace` | `pace` | Another pace from now on |

A command that does not apply (an unknown node, a property its kind does not have, a value out of
range) answers `invalid`; in a schedule it is logged and the schedule goes on. A service that does
not simulate answers `invalid` to every command.

## The faults

- **A node offline.** No uplinks, so the app sees it age. A downlink to a listening node is
  reported not delivered; one to a sleeping node waits on the dongle until its time to live
  ends. Further `set`s fill the dongle's queue and wait on the host, as with a node out of
  range; `online` delivers them.
- **A weak signal.** `rssi` with a low value.
- **The dongle unplugged.** `disconnect`: the app asks for the Radio Dongle, its nodes stay in
  sight and the bridge waits; frames sent meanwhile are lost. After `reconnect` the bridge reads the
  dongle again.
- **A full queue.** Not a command of its own: it comes of a sleeping node offline, as on the real
  dongle.

Adding or removing a node drops the serial link for a moment, so the bridge reads the registry
again, as it would after a replug.

A setting that starts the gateway again (`prefix`, `gateway.reset_on_attach`, the broker, the mode) plays the
scenario from its beginning, its schedule too. The simulated dongle is the gateway's whatever
`gateway.dongle` chooses.

## Limits

The simulation keeps the real dongle's limits (`tower_gateway`): 16 nodes in the registry, a
downlink queue of 4 items shared by all nodes and 2 per node. Beyond them the dongle answers
"full", as the firmware does. There is no battery: the radio protocol does not carry one yet
(T4).
