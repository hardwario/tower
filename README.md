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

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/gui/manual/img/dashboard.en.dark.webp">
  <img src="docs/gui/manual/img/dashboard.en.webp" alt="TOWER Playground, the desktop app: five nodes on its dashboard" width="760">
</picture>

## Layout

[The architecture](docs/architecture.md) is the page to read first: the parts, the data flow between a
node, its gateway and the computer, who owns what, and where a change goes.

```
tower/
├── Cargo.toml            host workspace: crates/*, cli, hil, gui/src-tauri (firmware/ excluded)
├── Cargo.lock            host lockfile (firmware/Cargo.lock is the firmware's own)
├── rust-toolchain.toml   the one toolchain (1.101.0 + rustfmt, clippy, llvm-tools, thumbv6m)
├── rustfmt.toml          the one house style (110 columns), applied everywhere
├── justfile              just check / test / fw / hil / gui
├── crates/               the shared crates, `crates/X` is the package `tower-X`:
│                         the wire, the firmware's hardware-free decisions, the host libraries
├── firmware/             tower-sdk: src/, examples/, bench/, apps/ (own workspace)
├── cli/                  tower-cli: the `tower` binary
├── gui/                  TOWER Playground: the npm project and src-tauri (tower-gui)
├── hil/                  tower-hil: the bench harness
├── fuzz/                 cargo-fuzz targets for the decoders and kernels (own workspace)
├── tools/                the repository's own scripts (Python), called by the recipes
├── docs/                 all documentation, by component (index: docs/README.md)
├── AGENTS.md             the operating manual for coding agents
├── SECURITY.md           vulnerability reporting
├── TASKS.md              the open work (every session keeps it current)
├── .claude/skills/       /bootstrap, /build
├── THIRD-PARTY-NOTICES.md  the licenses of what the app and the CLI ship (generated; the
│                         firmware's are in firmware/)
└── .github/              CI, the nightly and weekly runs, the release
```

## Documentation

Everything is in [`docs/`](docs/README.md), by component: the firmware SDK and its subsystem guides
(console, radio, storage, taf and the apps, the gateway, the modules, the LCD, the LED strip), the
`tower` CLI and its MQTT API, the desktop app's design, the protocol and the flasher, testing and the
security model. [TASKS.md](TASKS.md) holds the open work, [docs/decisions.md](docs/decisions.md) why
things are as they are.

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

just fw examples                   # the names of the examples
just fw flash example blinky       # build + flash over the UART bootloader (board attached)
tower logs                         # decoded console
tower                              # the console TUI: events, shell and logs
tower exec "system status"         # one shell command, its reply, exit

just gui dev                       # TOWER Playground in development mode
```

The radio products (a push button node, a Radio Dongle gateway, MQTT) are described in
[`docs/firmware/gateway.md`](docs/firmware/gateway.md).

Bench runs (`just hil bench`, `bench-power`, `bench-full`) flash real hardware; see
[`docs/hil/hil.md`](docs/hil/hil.md). Working with [Claude Code](https://claude.com/claude-code)?
Open it here and run `/bootstrap`; `AGENTS.md` gives it the whole-stack context.

## Releases

- `vX.Y.Z` tags release TOWER Playground (macOS dmg, Linux AppImage and .deb, Windows installer and a
  portable folder),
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
- No em or en dashes in code, comments, docs, UI texts or commit messages (`just style`).

## License

MIT, © 2026 HARDWARIO a.s.; see [`LICENSE`](LICENSE).
