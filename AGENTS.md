# AGENTS.md: the TOWER monorepo

This repository (`github.com/hardwario/tower`) holds the whole HARDWARIO TOWER software stack: the
shared wire protocol, the firmware SDK and product apps, the host `tower` CLI and its libraries, the
desktop app TOWER Playground, the bootloader engine and the HIL bench harness. It used to be a
control plane over five submodule repos; their full histories were imported, and every sibling is
now a **path dependency**, so the wire-format lockstep is a compile-time fact instead of a
tag-pinning discipline.

**Rules here, knowledge in `docs/`.** This file governs the layout, the naming, and the changes that
span several components. A component with rules of its own (`firmware/`, `cli/`, `hil/`,
`crates/protocol/`, `crates/flasher/`, `crates/mqtt/`, `crates/hub/`) has an `AGENTS.md` next to its
code; when you work inside one, read and obey it too. Those files hold only the rules for working
there and never repeat this one. Don't add a `CLAUDE.md` or `CLAUDE.local.md`: Claude Code (2.1.277
and later) reads `AGENTS.md` by itself, but not beside one of those. Everything else, the guides,
designs, APIs and bench records, lives in [`docs/`](docs/README.md), by component, mirroring the
code (`docs/firmware/`, `docs/cli/`, `docs/hil/`, `docs/protocol.md`, ...). A component's
`README.md` is a few lines: what the directory is, how to build or run it, and links into `docs/`.
New documentation goes to `docs/` and into its index, never into a README or an `AGENTS.md`.

---

## What TOWER is

HARDWARIO's wireless, modular IoT kit: the Core Module, an STM32L083CZ (Cortex-M0+, 192 KB of flash, 20 KB
of RAM) with a SPIRIT1 sub-GHz radio, as the nodes, and the same chip on a USB stick, the Radio Dongle, as
their gateway to a computer, where `tower` or TOWER Playground turns the network into MQTT. **Read
[docs/architecture.md](docs/architecture.md) first**: the parts, the data flow, who owns what, and where a
change goes.

## Layout and naming

| Path | What is there |
|------|---------------|
| `crates/` | The shared crates: the wire (`protocol`), the decisions the firmware builds on (`kv`, `net`, `radio`, `gateway`, `shell`, `hmi`, `strip`, `taf`, `modules`; `no_std`, no hardware), the host libraries (`flasher`, `host`, `mqtt`, `hub`, `rules`), the simulated network (`sim`, tests only) |
| `firmware/` | `tower-sdk` (library `tower`): the SDK in `src/`, `examples/` to learn from, `bench/` (tests and instruments for the boards), `apps/` (the products). Its **own Cargo workspace** |
| `cli/` | `tower-cli`, the `tower` binary |
| `gui/` | `tower-gui`, TOWER Playground (Tauri 2 + Svelte 5): an npm project, `src-tauri`, and `node-red/` (what the Flows page runs, an npm project of its own). Its design: `docs/gui/design.md` |
| `hil/` | `tower-hil`, the hardware-in-the-loop bench |
| `fuzz/` | The fuzz targets, a workspace of their own |
| `tools/`, `firmware/tools/`, `crates/*/tools/` | Python scripts behind the recipes |

- **Naming rule:** the directory `crates/X` holds the package `tower-X` (the Rust crate `tower_X`): short
  directories, prefixed packages. A `crates/X` is the hardware-free core, not the SDK module of the same
  name: `tower::radio` (the driver), `tower::shell`, `tower::taf`, `tower::modules::lcd`, and `tower gateway` is
  `crates/mqtt`, not `crates/gateway`.
- **Libraries never print** and own no policy of a front end; `tower` and TOWER Playground share them.
- **Third-party code inside ours** keeps its licence beside it: `crates/hmi/LICENSE-spleen`,
  `crates/strip/LICENSE-fastled`, `crates/net/LICENSE-x25519-cm0`.

Two Cargo workspaces:

- **Host workspace** (root `Cargo.toml`): `members = ["crates/*", "cli", "hil", "gui/src-tauri"]`, one
  root `Cargo.lock`, `[workspace.package]` inherited by every member, shared versions in
  `[workspace.dependencies]`, one `[profile.release]` for every host binary.
- **Firmware workspace** (`firmware/`): only the SDK package, with `firmware/.cargo/config.toml` (target
  `thumbv6m-none-eabi`, linker `flip-link`), the size-tuned profiles and its own `firmware/Cargo.lock`. It
  depends on `../crates/*` by path. That cargo config applies only when cargo runs **inside** `firmware/`,
  so never build it with `--manifest-path firmware/...` from the root: go through `just fw <recipe>`.

**One version** for everything a release ships (D23): `[workspace.package]` in the root `Cargo.toml`, which
`tower-cli` and `tower-gui` inherit, and the same number in `firmware/Cargo.toml` (the boot `Hello` and
`system status` show it) and `gui/package.json`; `just versions` compares them. The internal
crates are `0.0.0`, `publish = false`.

One `rust-toolchain.toml` (channel 1.101.0 + rustfmt, clippy, llvm-tools + thumbv6m), one `rustfmt.toml`
(110 columns, applied to everything), one `LICENSE`, one `SECURITY.md`, one `.github/`.

**A stale peer.** Every end decodes with the same `crates/protocol`, so a build can never mix schemas. What can
still differ at **run time** is a device flashed, or a `tower` binary installed, from another checkout:
every console frame carries `CONSOLE_TAG` and every radio envelope `RADIO_TAG`, 16-bit tags derived from the
schema's structural hash, so the stale side is refused (`SchemaMismatch`; `tower` prints a banner naming the
device's firmware and exits 125). The tag can't say which side is older: after a wire change, reflash the
boards and reinstall the CLI (`just install-cli`).

---

## Commands (root `justfile`)

```bash
just check                     # every hardware-free gate CI runs, both workspaces and the app (see below)
just test                      # host workspace tests (cargo test --workspace --exclude tower-gui --locked)
just fw <recipe...>            # a firmware/justfile recipe, run inside firmware/
just hil <recipe...>           # a hil/justfile recipe, run inside hil/
just gui <recipe...>           # a gui/justfile recipe, run inside gui/ (dev, check, build, firmware, flows, pictures, walk, install)
just install-cli               # cargo install --locked --path cli
just fmt                       # rustfmt both workspaces
just versions                  # one version everywhere (tools/version.py)
just style                     # no em or en dash in any file (tools/style.py)
just fuzz <target> [secs]      # cargo-fuzz one target (nightly + cargo-fuzz; docs/fuzzing.md), `just fuzz-all` = all
just mutants [crate...]        # cargo-mutants on the shared kernels (slow, not in check; docs/test-strategy.md)
just sim [runs] [first]        # the simulated radio network with random faults, many runs (docs/firmware/simulation.md)
just x25519                    # the module's X25519 assembly on an emulated Cortex-M0 (QEMU; crates/net/tools/x25519_cm0.py)
just mosquitto                 # the MQTT bridge against a real Mosquitto: TLS, logins, a restart (tools/mosquitto.py)
just home-assistant            # the gateway's nodes in a real Home Assistant, in a container (tools/home_assistant.py)
just notices [--check]         # regenerate both THIRD-PARTY-NOTICES.md (root, firmware/) after a dependency change (tools/notices.py)
```

`just check` = `check-host` (`versions`, `style`, fmt, clippy `-D warnings`, tests, tower-net's tests
on the firmware's compact SHA-256 backend (`test-sha2-compact`), `tower-hil --features power` clippy +
compile, the fuzz targets compile, the no_std build of the shared crates, rustdoc) + `check-firmware`
(`just fw ci`: fmt, MCU build, RAM budget, clippy, the two-board examples' other roles, rustdoc, the
lists of the recipes and the documents; plus `just fw build example blinky`) + `audit` (`cargo audit` on all three lockfiles, `npm audit`
on the app's and on Node-RED's) + `gui check` (`npm ci`, svelte-check, the unit tests, the UI smoke test of the
browser preview in Chrome, the bundle, clippy and tests of `tower-gui`, the real Node-RED as the app runs it) + `notices --check`
(`THIRD-PARTY-NOTICES.md` and `firmware/THIRD-PARTY-NOTICES.md` up to date).
It needs `flip-link`, `cargo-binutils`, `cargo-audit`, `python3` >= 3.11, Node >= 24 with npm,
Chrome, and network access for the advisory DB.

Firmware day to day (`just fw` lists everything): `just fw examples`, `just fw bench`, `just fw
apps` (the names), `just fw build example blinky`, `just fw flash example blinky` and `just fw run
app radio_button` (these two need the `tower` CLI on `PATH` and a board), `just fw bundle <dir>` (the
product images a release ships), `just fw test` (host tests of the shared crates the firmware builds
on). HIL: `just hil check` compiles the harness; `just hil bench`,
`bench-power`, `bench-full` FLASH the bench: only when the user asks and the bench is cabled.

The desktop app (`gui/`): the front end is an npm project (Vite, Svelte 5), the Rust side the
Tauri crate `tower-gui`; `just gui dev` runs both (`just gui` lists the app's recipes; inside
`gui/` they run as plain `just dev`, `just check`). `check-host`, `test` and `doc` exclude
`tower-gui`, so the host gates need neither Node nor the WebView's libraries; `gui check` is the
only recipe that compiles Tauri (Linux needs `libwebkit2gtk-4.1-dev` and `librsvg2-dev` for it).
`npm run test:ui:webkit` repeats the smoke test in WebKit, which macOS and Linux render the app
with (once: `npx playwright-core install webkit`); CI runs both.

Plain cargo works for the host workspace from the root: `cargo test -p tower-protocol`,
`cargo build --release -p tower-cli` (binary `target/release/tower`). Linux needs
`libudev-dev` + `pkg-config` (serialport), and `perl` + `make` + a C compiler: the CLI links
OpenSSL statically from source (`openssl/vendored`), the TLS stack of its MQTT links there.

## Skills

| Skill | Use it to... |
|-------|--------------|
| `/bootstrap` | Check a fresh clone: rustup + the pinned toolchain (components, thumbv6m), just, flip-link, cargo-binutils, python3 >= 3.11, the `tower` CLI build. Reports; installs only rustup targets/components. |
| `/build` | Run the root gates (`just check`, or one part of it). Hardware-free, never flashes. |

Definitions live in `.claude/skills/<name>/SKILL.md`.

---

## Changing the wire format (the runbook)

postcard is **not self-describing**: field order and variant indices are the wire. There are no
version constants to bump, no compatibility with older peers and no negotiation:

1. **Change the types** in `crates/protocol` (`src/msg.rs`, `src/mgmt.rs`: console;
   `src/radio.rs`: the radio application schema) and every caller in `firmware/`, `cli/` and
   `hil/` in the same commit (they build against the change at once; the compiler finds them).
2. **Every end rebuilds from that checkout**: reflash the boards, reinstall the CLI
   (`just install-cli`). A stale peer is rejected by its tag: `CONSOLE_TAG` / `RADIO_TAG` are
   derived from the schema at compile time, so any change that reaches the bytes moves them.

The framing itself (header, COBS, CRC) is not hashed; `crates/protocol/tests/framing.rs` pins
it. Details: `crates/protocol/AGENTS.md`, "Changing the wire".

## Tags and releases

- `vX.Y.Z` releases the one release line (D23): `.github/workflows/release.yml` checks that the
  tag is the version every file states (`tools/version.py --check`), the commit is on `main` and CI
  is green for it, then builds TOWER Playground (`tower-gui-vX.Y.Z-macos-universal.dmg`,
  `-linux-x86_64.AppImage`, `-linux-amd64.deb`, `-windows-x64-setup.exe`, `-windows-x64-portable.zip`), the `tower` archives
  (`tower-cli-vX.Y.Z-<target>`, every Linux target in a cross image so the binary needs glibc 2.28 at
  most, macOS one universal binary) and `tower-firmware-vX.Y.Z.zip` (`just fw bundle`: the product
  firmware of the same commit, the matched set for both programs), with checksums and signed build-provenance
  attestations. The macOS and Windows files are signed in the `signing` environment (release
  tags only). The steps of a release, the environment and its renewal: `docs/release.md`. The app's build is
  `.github/workflows/build-gui.yml`, which `nightly.yml` runs every night at 03:30 Prague time
  when `main` moved (and on demand: `gh workflow run nightly.yml --ref main`), and which runs
  itself on a pull request that changes the build's files (its `paths`). Those runs leave the app
  to try, unsigned and kept 7 days: macOS asks before it opens it (System Settings, Privacy &
  Security, Open Anyway), Windows SmartScreen shows "More info", then "Run anyway".
- Tags are immutable (a ruleset), so a release whose build fails burns its version. Before
  tagging, after any change to the build or its dependencies, dry-run the release: run the
  workflow by hand on `main` (`gh workflow run release.yml --ref main`, or `--ref <branch>` to
  try a branch's build before it merges); it runs the checks and
  every build and uploads the results as workflow artifacts, but skips the tag gate, signs
  nothing and publishes nothing. Bump the version in the root `Cargo.toml`, `firmware/Cargo.toml` and
  `gui/package.json` together with the three lockfiles (`Cargo.lock`, `firmware/Cargo.lock`,
  `gui/package-lock.json`; every build is `--locked`, `just versions` checks), and tag only a commit
  whose CI run finished green (not cancelled). Tagging is the user's call.
- `tower-protocol`, `tower-flasher` and the other `crates/*` are internal path dependencies
  (`0.0.0`, `publish = false`): no releases, no tags. `v*` are the only new tags; the line
  started as `cli-v1.0.0` to `cli-v1.2.0` (the `tower` binary alone) and continues at `v1.3.0`
  (the tags imported with the old repositories' histories were deleted).

---

## Tasks and sessions (`TASKS.md`)

[TASKS.md](TASKS.md) is the one list of work: numbered **tasks** (`T1`, `T2`, ...) and the numbered
**decisions** (`D1`, `D2`, ...) that wait for the maintainer; the answered ones are in
[docs/decisions.md](docs/decisions.md). Every working session must be resumable from
it alone, so:

- **Before you begin** any piece of work, add its task (or set an existing one `in progress`)
  with the plan as a checklist. A question only the maintainer can answer becomes a new decision,
  with the options and your recommendation.
- **While you work**, tick the checklist as steps finish (an interrupted session resumes from the
  first unticked step).
- **Once it is resolved**, the task becomes **one line** in *Done*: number, title, date, commits. What
  somebody still needs to know of it goes to the page in `docs/` it belongs to, before the task's text
  goes. An answered decision moves to `docs/decisions.md`: the answer, its date, why, and what was
  passed over.
- Numbers are never reused or renumbered. Refer to items by number (`T3`, `D6`) in commits,
  comments and reports.
- Every section (*In progress*, *Decisions*, *Tasks*, *Done*) lists its items by number, highest
  first; a new item goes on top of its section, a moved one to its place.
- The GUI's work is in this list too (T36, T40 onwards). Its items were `GT1` to `GT8` and
  `GD1` to `GD6` in `gui/TASKS.md` until 2026-12-15 (T48); each keeps its old number in its
  title, as tools outside the repository cite them.

The file changes with the work it tracks and is committed with it (commits still only when the
user asks).

## Conventions

- **Develop straight on `main`.** No feature branches unless the user explicitly asks.
  **Commit, tag and push only when the user requests it.** Pushes use SSH
  (`git@github.com:hardwario/tower.git`).
- License is **MIT** (© 2026 HARDWARIO a.s.), one root `LICENSE`.
- Regulatory citations in the radio code (FCC §15.247, EN 300 220, the EU duty cycle) are real
  and load-bearing: **never** remove or alter them.
- The design-rationale comments are load-bearing everywhere; don't strip them.
- **Toolchain:** `rust-toolchain.toml` pins Rust (channel 1.101.0) for both workspaces and for CI,
  whose jobs install what that file names (`rustup toolchain install`); `rust-version` is inherited
  from `[workspace.package]`, the firmware's own workspace repeats it.
- **Formatting:** one `rustfmt.toml` (110 cols, stable options only; comment content is never
  reflowed), `cargo fmt --all` in both workspaces (`just fmt`), gated in CI.
- **Languages besides Rust:** repository tooling is **Python**, 3.11 or later (the standard library
  only, typed, `tools/` at the root when it spans components, a component's own `tools/` otherwise;
  the one script with packages to install is the bench's `hil/ppk2d.py`, `hil/requirements.txt`). The
  desktop app's front end, its tests, its scripts and its
  configs are **TypeScript** with strict types (`gui/tsconfig.json`; svelte-check checks them
  all, Node runs the scripts as they are): no plain JavaScript files. Don't add a third
  language.
- **CI / supply chain:** `.github/workflows/ci.yml` (jobs `host`, `host-os`, `gui`,
  `firmware`, `audit`; the fast gates of every push and pull request, each step a recipe of the
  justfiles, so CI and `just check` cannot drift apart), `nightly.yml` (the slower builds, when
  `main` moved), `weekly.yml` (the long searches: random runs of the simulated network, random users of the app, fuzzing,
  mutation tests), `release.yml` and `build-gui.yml` (the app's installers, which the release and
  the nightly call). Every GitHub Action is pinned to a full commit SHA with a `# vX.Y.Z`
  comment (bumped with a 7-day cooldown; by hand until D28 names Dependabot's successor); workflow
  tokens are read-only by default (`permissions: contents: read`; write only in the release
  `publish` job, and the release `sign` job's OIDC token for Azure; `actions: read` for the jobs
  that read workflow runs, release's `verify` and the nightly's `gate`); checkouts use
  `persist-credentials: false`; every cargo call is `--locked`; `cargo-audit` checks all three
  lockfiles (host, firmware, fuzz; vulnerabilities fail, unmaintained warnings don't) and `npm
  audit` the app's two (`npm ci` installs exactly `gui/package-lock.json` and `gui/node-red/package-lock.json`;
  the exceptions of Node-RED's are in `gui/scripts/flows-audit.ts`). No dependency is younger than 7 days:
  cargo and npm refuse it (`.cargo/config.toml`, `gui/.npmrc`, `gui/node-red/.npmrc`), and only the one fix of a
  hole goes past them, by hand (the command is in `.cargo/config.toml`). Security reports go
  through GitHub private vulnerability reporting
  (`SECURITY.md`). The threat model, mechanisms and residual risks are in `docs/security-model.md`:
  update it with any change to keys, counters, pairing, the MQTT access policy or readout
  protection.

## Compatibility: none, until the maintainer says "production"

TOWER (this new generation) has **no users yet**, so there is **no backward-compatibility
obligation anywhere**: wire formats, the radio protocol and pairing, EEPROM layouts, MQTT topics
and payloads, CLI flags and exit codes, settings and crate APIs may all change freely. Don't add
legacy paths, migrations, version negotiation, deprecation periods or "keep the old one for a
release" shims. When something changes, change it everywhere in the same commit. Keep only
mismatch **detection** (the schema tags), so a stale board or an old installed `tower` is caught
instead of silently mis-decoding.

This rule ends on the day the maintainer says "production". What holds from then on is decided (D39
to D45 in [docs/decisions.md](docs/decisions.md)), what has to be built before that day is T14 in
[TASKS.md](TASKS.md), and replacing this section with those rules is part of it.

## Writing style

No em or en dashes. This applies everywhere: code, comments, docs, UI texts and commit messages. Use a comma, a semicolon, a colon or parentheses, or split the sentence. A plain hyphen is fine.

## Don't

- Don't add version numbers, compatibility shims or migrations to the wire: change the types,
  rebuild every end from the same checkout, and let the schema tags refuse a stale peer.
- Don't depend on a sibling crate by git tag or registry version; use the workspace path
  dependency (`tower-protocol.workspace = true`, or `{ path = "../crates/..." }` from the
  firmware).
- Don't build the firmware with a bare `cargo build` from the root or with `--manifest-path
  firmware/...`; run cargo inside `firmware/` (`just fw <recipe>`).
- Don't run `hil`'s bench recipes (`just hil bench*`), which flash hardware, unless the user asks.
- Don't reference a GitHub Action by tag or branch, or widen a workflow's `permissions:`; pin
  the full commit SHA (with its `# vX.Y.Z` comment) and grant write only to the job that needs it.
- Don't commit, tag or push anything unless the user asked.
- Don't start or finish a piece of work without updating [TASKS.md](TASKS.md) (see *Tasks and
  sessions*).
- Don't use em or en dashes anywhere (see *Writing style*).
- Don't add backward-compatibility code (legacy formats, migrations, shims) while TOWER has no
  users (see *Compatibility*).
