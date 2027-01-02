# TOWER documentation

All of TOWER's documentation, by component, mirroring the code. The repository's
[README](../README.md) has the quick start; [TASKS.md](../TASKS.md) holds the open work.

**New to TOWER?** [Getting started](getting-started.md) leads from a kit on the table to its values
on your screen and in MQTT.

**New to the code?** [The architecture](architecture.md): the parts, the data flow, who owns what, where a
change goes. [Decisions](decisions.md): what the maintainer decided, and why. [Releasing](release.md): the steps,
the files, the signing.

## Firmware (`firmware/`)

| Guide | What it covers |
|---|---|
| [SDK](firmware/sdk.md) | Start here: quick start, the module layout, LED indication, low power, the examples, bench programs and apps, building and flashing |
| [Console](firmware/console.md) | The framed host link (logs, events, the shell), logging style, the Core Module r1 native USB |
| [Radio](firmware/radio.md) | The SPIRIT1 stack: the secured network layer, pairing, node classes, spectrum rules (EU 868, US 915) |
| [Storage](firmware/storage.md) | The power-loss-safe EEPROM key-value store, wear, compaction |
| [taf](firmware/taf.md) | The TOWER Application Framework and its radio node apps, the app contract |
| [Gateway](firmware/gateway.md) | The radio product end to end: node, `radio_gateway` on the Radio Dongle, `tower gateway` |
| [HMI](firmware/hmi.md) | The LCD Module driver and the HMI framework: drawing, fonts, menus, input |
| [LED strip](firmware/strip.md) | The WS2812/SK6812 driver, the render pipeline, effects, the `led_strip` app |
| [PIR](firmware/pir.md) | The PIR Module (PYQ 1648 DigiPyro): its interfaces, timing, tuning |
| [Modules](firmware/modules.md) | The Climate, CO2, Relay and Sensor Modules, the VOC-LP Tag: their parts, drivers, timing and power |
| [Simulation](firmware/simulation.md) | The gateway and nodes on the computer: the firmware's own code in a simulated radio network, random faults, how to read a failing run |
| [Test plan](firmware/test-plan.md) | The hardware validation suite: every subsystem's pass signals and edge cases |
| [Recorded test runs](firmware/results/) | One file per run on the boards, by date |

## Host (`cli/`, `crates/host`, `crates/mqtt`, `crates/hub`, `crates/rules`)

| Guide | What it covers |
|---|---|
| [CLI](cli/cli.md) | The `tower` binary: install, usage, the gateway and MQTT bridge, flashing, exit codes |
| [Terminal screens](cli/tui.md) | `tower console` and `tower gateway`: the panes, the keys, the simulated network |
| [MQTT API](cli/mqtt-api.md) | The topics and payloads of `tower gateway` |
| [MCP server](mcp.md) | TOWER Playground's MCP endpoint for AI assistants and tests: turning it on, access, the tools |

## TOWER Playground (`gui/`)

| Guide | What it covers |
|---|---|
| The manual: [English](gui/manual/en.md), [Czech](gui/manual/cs.md) | For its users: the first node, every page, what to do when something does not work. The app shows the same text |
| [Rules](rules.md) | What each part of a rule means exactly, and `rules.json` |
| [Design](gui/design.md) | What the app is made of and why: what holds for every page, each page, the front end, the IPC contract, languages, testing |
| [Flows](gui/flows.md) | For its users: Node-RED in the app, the examples, the topics, a flow that breaks, flows from the previous Playground |
| [Simulation](gui/simulate.md) | The simulated Radio Dongle: starting the app on it, the scenario file, the commands and faults while it runs, its limits |
| [Node-RED](gui/node-red.md) | What the previous generation's Node-RED flows did, why Playground bundled it, what it costs the app to have it again (D21, revised by D46) |

## Shared crates (`crates/`)

| Guide | What it covers |
|---|---|
| [Protocol](protocol.md) | `tower-protocol`: framing, the schemas, the schema tags, changing the wire |
| [Flasher](flasher.md) | `tower-flasher`: the UART and USB DFU bootloader engines, readout protection |

The other crates are documented in their rustdoc (`just doc` at the repo root).

## Testing

| Guide | What it covers |
|---|---|
| [Test strategy](test-strategy.md) | What the tests cover, the layers worth adding, what comes before the first users |
| [HIL harness](hil/hil.md) | `hil/`: the hardware-in-the-loop harness |
| [HIL bench](hil/bench.md) | The bench's inventory, cabling and setup |
| [Fuzzing](fuzzing.md) | `fuzz/`: the cargo-fuzz targets |

## Security

[Security model](security-model.md): the threat model, the mechanisms, the residual risks.
