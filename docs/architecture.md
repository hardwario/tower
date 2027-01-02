# The architecture

What TOWER's software is made of, how the data flows, who owns what, and where a change goes. One page;
each part has its own guide ([index](README.md)).

TOWER is a wireless, modular IoT kit. A **Core Module** (STM32L083CZ, Cortex-M0+, 192 KB of flash, 20 KB of
RAM, a SPIRIT1 sub-GHz radio) with the modules on it is a **node**: it measures, switches and reports. The
**Radio Dongle**, the same chip on a USB stick, is the **gateway** of up to 16 nodes. A program on the
computer, `tower` or TOWER Playground, talks to the gateway over the serial port and turns the network
into MQTT. Firmware goes into a board over the wire (`tower flash`, or SWD); there is no update over the air,
by design.

## The data flow

```
  node (Core Module)            gateway (Radio Dongle)          computer
 ┌──────────────────────┐      ┌────────────────────┐     ┌────────────────────────────────────────┐
 │ app: radio_climate…  │      │ app: radio_gateway │     │ tower gateway / TOWER Playground       │
 │ taf: what to report, │      │ the registry, the  │     │ crates/mqtt: the bridge                │
 │ when, sets, shell    │      │ downlink queue     │     │   engine ⇄ broker (its own or another) │
 │ tower::radio::net    │◀────▶│ tower::radio::net  │◀───▶│                     ▲                  │
 └──────────────────────┘ air  └────────────────────┘ USB └─────────────────────┼──────────────────┘
   uplinks / downlinks           console frames             MQTT: tower/…        │
   sealed, AES-128-CCM           framed serial console                 tower nodes, Node-RED,
   RADIO_TAG                     CONSOLE_TAG                           Home Assistant, scripts
```

- **On the air** (`crates/protocol`, `radio`): a node sends values, events and a heartbeat; a downlink (a
  `set`, a shell line) goes to a sleeping node in the window after its own uplink, to a listening one at once.
  [Radio](firmware/radio.md), [Gateway](firmware/gateway.md).
- **On the serial cable** (`msg`, `mgmt`): every board speaks the same framed console, COBS + CRC-32 around
  postcard: logs, events, the shell, and on the gateway the management channel too.
  [Protocol](protocol.md), [Console](firmware/console.md).
- **On MQTT**: topics and JSON for everybody else. [MQTT API](cli/mqtt-api.md).

postcard does not describe itself, so both ends of a link are built from one `crates/protocol`. Inside the
repository that is a path dependency, a fact of the build. At run time every frame carries a tag derived from
the schema's types, and a board or a program from another checkout is refused instead of misread.

## The parts

`crates/X` holds the package `tower-X`, so that the crate `tower_radio` is never confused with the SDK's module
`tower::radio`.

**Shared with the firmware** (`no_std`, no hardware, tested on the computer):

| Crate | What it is | What it is not |
|---|---|---|
| `protocol` | The wire: framing, the console, management and radio schemas, their tags, the nodes' property tables (`props`, `table`), the console's transmit ring | |
| `net` | The decisions behind the radio network's security: replay, the TX counter's watermark, ACK, pairing, key renewal, X25519 (on the module x25519-cm0, MIT), the hop schedule's clock | The network layer (`tower::radio::net`) |
| `radio` | What a frame is on the air: its layout, AES-CCM and the nonce; airtime, duty cycle, the hop permutation, retries: the regulations' arithmetic | The SPIRIT1 driver (`tower::radio`) |
| `gateway` | The gateway firmware's decisions: the node registry's records, the downlink queue | `tower gateway` (`crates/mqtt`) |
| `kv` | The EEPROM key-value store's format, safe against a power cut | `tower::storage`, which puts it on the chip |
| `shell` | The device shell's pure parts: addresses, paging, completion | The shell (`tower::shell`) |
| `taf` | The application framework's pure parts: report policy, clock, weekly program, thermostat | The runtime (`tower::taf`) |
| `modules` | The modules' sensor conversions, frames and pin patterns | Their drivers (`tower::modules::climate`, ...) |
| `hmi` | The display: framebuffer, drawing, the Spleen fonts (BSD-2-Clause), menus, gestures | The LCD driver (`tower::modules::lcd`) |
| `strip` | LED strip effects and the render pipeline (the fire is FastLED's, MIT) | The WS2812 driver (`tower::drivers::ws2812`) |

**On the computer only:**

| Crate | What it is |
|---|---|
| `flasher` | The STM32 ROM bootloader, over UART and USB DFU: flash, erase, verify, chip, readout protection |
| `host` | The computer's end of the serial console: ports, sessions, the console as `tower` and the app show it (`console`, no I/O), the management channel, safe text, the data folder |
| `mqtt` | The bridge: its engine (no I/O), its serial and MQTT threads, the embedded broker and TLS, the MQTT API's topics and payloads, the client of `tower nodes` |
| `hub` | The service TOWER Playground runs: the gateway it supervises, its settings, the history (SQLite), the rules at work, flashing and the console of a board, the Node-RED it runs for the Flows page, the MCP server, the simulated dongle |
| `rules` | What a [rule](rules.md) is, and the engine that runs them; no I/O and no clock |
| `sim` | The radio network in simulation: the firmware's own files over a simulated radio, EEPROM and clock (tests only) |

Those crates are libraries that never print; a program decides what its user sees.

**The programs:**

| Path | Package | What it is |
|---|---|---|
| [`firmware/`](../firmware) | `tower-sdk` (library `tower`) | The Embassy SDK (`src/`), the examples to learn from (`examples/`), tests and instruments for the boards (`bench/`), the TOWER IoT Kit's products (`apps/`). A Cargo workspace of its own, for thumbv6m |
| [`cli/`](../cli) | `tower-cli` (binary `tower`) | The command line and the terminal screens |
| [`gui/`](../gui) | `tower-gui` | TOWER Playground, the desktop app (Tauri 2, Svelte 5); `node-red/` in it is the program around Node-RED that the app starts for [Flows](gui/flows.md) |
| [`hil/`](../hil) | `tower-hil` | The bench: builds images, flashes real boards, reads their consoles, measures power |
| [`fuzz/`](../fuzz) | | Fuzz targets for the decoders and the decisions, on nightly |

Dependencies point one way: programs to host libraries to `protocol`; the firmware to the shared crates only.

## Who owns what

| | Owner | Others |
|---|---|---|
| A node's settings, its key, its counters | The node, in its EEPROM | The gateway has the same key; the computer asks and sets |
| Which nodes there are, their names and keys | The gateway's registry, in its EEPROM | The bridge reads the list at start and publishes it; it keeps no list of its own |
| What a node can report and be told | The app's property table, in the app's file (a standard kind's in `crates/protocol/src/props.rs`) | The node sends it once per firmware; the computer keeps it by its fingerprint |
| Values, and when they were seen | The node says them, the bridge stamps the time | Retained topics are a copy, no memory of record |
| What the values were before, and the rules | The app, in its data folder (`history.db`, `rules.json`), while it runs | |
| The time of day | The computer, which tells the gateway's nodes | A node keeps it on its crystal |
| The serial port of the gateway | One bridge at a time (`tower gateway` or TOWER Playground) | `tower nodes` and everybody else go over MQTT |
| What may be on the air, and when | `crates/radio` (FCC §15.247, EN 300 220) | The apps cannot pass over it |

## Where a change goes

| The change | The place |
|---|---|
| A new value, control or setting of a node | Its app and its property table; `tower` and MQTT show it without a change ([taf](firmware/taf.md)) |
| A new node app | `firmware/apps/` on taf ([taf](firmware/taf.md), "Writing an app") |
| A new module or sensor | The arithmetic in `crates/modules`, the chip's driver in `firmware/src/drivers/`, the module's in `firmware/src/modules/` ([modules](firmware/modules.md)) |
| A field or a message between the boards, or to the computer | `crates/protocol`, and every end in the same commit ([protocol](protocol.md), "Changing the schema") |
| A decision about keys, counters, replay, pairing | `crates/net` with its tests, then `firmware/src/radio/net/`, then [security-model.md](security-model.md) |
| A topic, a payload, a request | `crates/mqtt`, then [mqtt-api.md](cli/mqtt-api.md) (a test compares the two) |
| A command of `tower` | `cli/`, then [cli.md](cli/cli.md) (a test compares the two) |
| A window or a page | `gui/`; what it needs from the network comes through `crates/hub` ([design](gui/design.md)), and its chapter of [the manual](gui/manual/en.md) in both languages |
| What a rule can say | `crates/rules`, its check in `crates/hub/src/rules.rs`, the form in `gui/src/views/rules/`, then [rules.md](rules.md) |
| A check every push runs | A recipe of a justfile; the CI workflow calls it ([test strategy](test-strategy.md)) |
| What a release ships, and its version | `firmware/tools/bundle.py`, `tools/version.py`, `.github/workflows/release.yml` |

Why things are as they are: [decisions](decisions.md).
