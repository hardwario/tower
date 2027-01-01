# TOWER

**The HARDWARIO TOWER software stack in one repository:** the shared wire protocol, the
Embassy firmware SDK and product apps for the Core Module, the host `tower` CLI and its
libraries, the desktop app TOWER Playground, the STM32 bootloader engine and the
hardware-in-the-loop bench harness.

TOWER is HARDWARIO's wireless, modular IoT kit. The Core Module is an **STM32L083CZ** (Arm
Cortex-M0+) with a **SPIRIT1 sub-GHz radio** (EU 868 / US 915 MHz, AES-128-CCM secured). The
firmware emits a **framed serial console**; the `tower` CLI decodes and renders it, flashes
boards over the STM32 UART bootloader (USB DFU on the bridge-less Core Module r1.x), and bridges
the radio network to MQTT. Firmware is
loaded over the wire (`tower flash`, or SWD); there is no over-the-air update path, by design.

**You have a kit and want to use it?** [Getting started](docs/getting-started.md): the firmware into
the boards, the first node paired, its values on the screen and in MQTT. The rest of this page is
for those who build TOWER.

## Layout

| Path | Package | Role |
|------|---------|------|
| [`crates/protocol`](crates/protocol) | `tower-protocol` | The wire contract: COBS + CRC-32 framing and the postcard console, management and radio schemas (`no_std`). |
| [`crates/kv`](crates/kv) | `tower-kv` | Power-loss-safe EEPROM key-value codec behind the SDK's storage (`no_std`, hardware-free). |
| [`crates/net`](crates/net) | `tower-net` | Decision kernels of the radio network layer's security invariants (replay, nonce, ACK, FHSS epoch, pairing). |
| [`crates/radio`](crates/radio) | `tower-radio` | Radio timing / CCM / compliance logic the SDK builds on (duty cycle, time-on-air, FHSS hops); not the SPIRIT1 driver. |
| [`crates/gateway`](crates/gateway) | `tower-gateway` | Decision core of the Radio Dongle gateway firmware (node registry, downlink queue); not the `tower gateway` command. |
| [`crates/shell`](crates/shell) | `tower-shell` | Pure kernels behind the device shell (address parsing, pagination, TAB completion). |
| [`crates/hmi`](crates/hmi) | `tower-hmi` | The HMI core behind the LCD Module: a 1-bit framebuffer, drawing, the bundled Spleen fonts, images, menus, button gestures (`no_std`, hardware-free); not the LCD driver. |
| [`crates/strip`](crates/strip) | `tower-strip` | The LED strip effects core: frame, effects, colours and palettes, the render pipeline (gamma, RGBW white, dithering, current limit); not the WS2812 driver (`no_std`, hardware-free). |
| [`crates/taf`](crates/taf) | `tower-taf` | The TOWER Application Framework's kernels: report policy, wall clock, weekly program, thermostat demand (`no_std`, hardware-free); the runtime is `tower::taf` ([`docs/firmware/taf.md`](docs/firmware/taf.md)). |
| [`crates/modules`](crates/modules) | `tower-modules` | The hardware-free cores of the module drivers: the Climate Module's sensor conversions, the CO2 Module's LP8 frames, the Relay Module's H-bridge patterns (`no_std`); the drivers are `tower::climate_module`, `tower::co2_module`, `tower::relay_module` ([`docs/firmware/modules.md`](docs/firmware/modules.md)). |
| [`crates/flasher`](crates/flasher) | `tower-flasher` | The flasher, around the STM32 ROM bootloader: UART flash / erase / verify, chip info, readout protection, NRST/BOOT0 reset pulses; USB DFU for the Core Module r1.x. |
| [`crates/host`](crates/host) | `tower-host` | The host side of the framed console, shared by the CLI and TOWER Playground: port selection and reset pulses, the console session, the management channel, terminal-safe text, the data folder. |
| [`crates/mqtt`](crates/mqtt) | `tower-mqtt` | The host MQTT bridge, shared by the CLI and TOWER Playground: the bridge engine, the embedded broker and its TLS front end, the MQTT API's topics and payloads, cable pairing, the RPC client. |
| [`crates/hub`](crates/hub) | `tower-hub` | The headless service TOWER Playground runs: the gateway it supervises, the MQTT link it reads the network through, its settings and lock, a simulated dongle. |
| [`crates/rules`](crates/rules) | `tower-rules` | The rules engine of the host side (no I/O, no clock): the rule data TOWER Playground edits, the engine, the `Rule` trait for rules written in Rust. |
| [`crates/sim`](crates/sim) | `tower-sim` | The radio network simulated on the computer: the firmware's own files over a simulated radio, EEPROM and clock, thousands of networks with random faults (tests only; [`docs/firmware/simulation.md`](docs/firmware/simulation.md)). |
| [`firmware/`](firmware) | `tower-sdk` (lib `tower`) | Embassy firmware SDK, `examples/` and the TOWER IoT Kit product `apps/`. Its own Cargo workspace for `thumbv6m-none-eabi`. |
| [`cli/`](cli) | `tower-cli` (bin `tower`) | Host CLI/TUI: logs, events, shell, flash / erase / reset / chip / protect, `tower gateway` (radio to MQTT), `tower nodes`, `tower net`. |
| [`gui/`](gui) | `tower-gui` | TOWER Playground, the desktop app (Tauri 2 + Svelte 5): pairing, watching, rules, MQTT and flashing in one window. A skeleton for now; the design is [`docs/gui/design.md`](docs/gui/design.md), the work in [`TASKS.md`](TASKS.md) (T36, T40 onwards). |
| [`hil/`](hil) | `tower-hil` | HIL bench harness: builds images from `firmware/`, flashes real boards, decodes the console natively, measures power (PPK2). |

**Naming rule:** the directory `crates/X` holds the package `tower-X`. Short directories,
prefixed packages, so the crate names (`tower_net`, `tower_radio`, ...) can't be confused with
the SDK's own modules (`tower::radio`, `tower::shell`) or the `tower` commands.

Siblings depend on each other **by path**: the firmware, the CLI and the HIL harness all build
the one `crates/protocol` tree, so the wire format cannot drift between them at build time
(postcard is not self-describing; this used to be a tag-pinning discipline across five
repositories, whose full histories were imported here).

```
tower/
├── Cargo.toml            host workspace: crates/*, cli, hil, gui/src-tauri (firmware/ excluded)
├── Cargo.lock            host lockfile (firmware/Cargo.lock is the firmware's own)
├── rust-toolchain.toml   the one toolchain (1.101.0 + rustfmt, clippy, llvm-tools, thumbv6m)
├── rustfmt.toml          the one house style (110 columns), applied everywhere
├── justfile              just check / test / fw / hil / gui
├── crates/               protocol, kv, net, radio, gateway, shell, hmi, strip, taf, modules,
│                         flasher, host, mqtt, hub, rules, sim
├── firmware/             tower-sdk: src/, examples/, apps/, tools/ (own workspace)
├── cli/                  tower-cli: the `tower` binary
├── gui/                  TOWER Playground: the npm project and src-tauri (tower-gui)
├── hil/                  tower-hil: the bench harness
├── fuzz/                 cargo-fuzz targets for the decoders and kernels (own workspace)
├── docs/                 all documentation, by component (index: docs/README.md)
├── AGENTS.md             the operating manual for coding agents
├── SECURITY.md           vulnerability reporting
├── TASKS.md              open work and decisions (every session keeps it current)
├── .claude/skills/       /bootstrap, /build
├── THIRD-PARTY-NOTICES.md  the licenses of what the app and the CLI ship (generated; the
│                         firmware's are in firmware/)
└── .github/              CI and the release workflow
```

## Documentation

Everything is in [`docs/`](docs/README.md), by component: the firmware SDK and its subsystem
guides (console, radio, storage, taf and the apps, the gateway, the LCD, the LED strip, PIR), the
`tower` CLI and its MQTT API, the desktop app's design, the protocol
and the flasher, testing (HIL, fuzzing) and the security model. [TASKS.md](TASKS.md) holds the open work and the decisions.

## Quick start

Prerequisites: [rustup](https://rustup.rs) (`rustup toolchain install` in the checkout installs
the toolchain pinned in `rust-toolchain.toml`), [`just`](https://just.systems) >= 1.59,
`python3` >= 3.11, and for the firmware `cargo install --locked flip-link cargo-binutils`. On
Linux also `libudev-dev` + `pkg-config`, and `perl` + `make` + a C compiler (the `tower` CLI
builds OpenSSL from source for MQTT over TLS); join the `dialout` group to open serial ports
(`sudo usermod -aG dialout $USER`, then log in again). For the desktop app: Node >= 24 with npm,
and on Linux `libwebkit2gtk-4.1-dev` + `librsvg2-dev`.

```bash
git clone https://github.com/hardwario/tower.git
cd tower

cargo install --locked --path cli  # the `tower` CLI on your PATH (= just install-cli)
tower devices --ask                # the connected boards, and what each one runs

just fw examples                   # firmware example names
just fw flash example blinky       # build + flash over the UART bootloader (board attached)
tower logs                         # decoded console
tower                              # the console TUI: events, shell and logs
tower exec "system resource print"  # one shell command, its reply, exit

just gui dev                       # TOWER Playground in development mode
```

The radio products (a push button node, a Radio Dongle gateway, MQTT) are described in
[`docs/firmware/gateway.md`](docs/firmware/gateway.md).

Bench runs (`just hil bench`, `bench-power`, `bench-full`) flash real hardware; see
[`docs/hil/hil.md`](docs/hil/hil.md). Working with [Claude Code](https://claude.com/claude-code)?
Open it here and run `/bootstrap`; `AGENTS.md` gives it the whole-stack context.

## Releases

- `vX.Y.Z` tags release TOWER Playground (macOS dmg, Linux AppImage and .deb, Windows portable exe),
  the `tower` binary (cross-platform archives `tower-cli-vX.Y.Z-<target>`) and the product
  firmware of the same commit (`tower-firmware-vX.Y.Z.zip`), signed on macOS and Windows, with
  checksums and signed build-provenance attestations (`gh attestation verify <file> --repo
  hardwario/tower`). Until `v1.3.0` the line was `cli-vX.Y.Z` (the `tower` binary alone).
- The other crates are internal path dependencies (version `0.0.0`, never published) and are not
  released on their own. The wire has no version: every frame and radio envelope carries a schema
  tag derived from `crates/protocol`'s types, so a board or a `tower` binary built from another
  checkout is refused.

## Contributing

```bash
just check                         # every hardware-free gate (what CI runs)
just test                          # host workspace tests
```

`just check` also needs `cargo install --locked cargo-audit` and network access (the RustSec
advisory database).

- Develop straight on `main`. A wire-format change is one commit across `crates/protocol` and
  its callers; see the runbook in [`AGENTS.md`](AGENTS.md).
- Security issues: see [`SECURITY.md`](SECURITY.md) (private vulnerability reporting). What the stack
  protects, against whom and its known limits: [`docs/security-model.md`](docs/security-model.md).
- No em or en dashes in code, comments, docs, UI texts or commit messages.

## License

MIT, © 2026 HARDWARIO a.s.; see [`LICENSE`](LICENSE).
