# HARDWARIO TOWER monorepo: task runner (https://just.systems)
#
# Two Cargo workspaces live here: the HOST workspace (this directory: crates/*, cli, hil,
# gui/src-tauri) and the FIRMWARE workspace (firmware/, thumbv6m + flip-link via
# firmware/.cargo/config.toml). The host recipes below run cargo from this directory; the firmware
# ones delegate to firmware/justfile, whose recipes run inside firmware/ so its cargo config
# applies. The desktop app (gui/: a Svelte front end and the `tower-gui` crate) has its own
# gui/justfile; its recipes need Node >= 24 and npm.
#
#   just check                     # every hardware-free gate CI runs (both workspaces, the app)
#   just test                      # host workspace tests
#   just fw build example blinky   # any firmware/justfile recipe (`just fw` lists them)
#   just hil check                 # any hil/justfile recipe (`just hil` lists them)
#   just gui dev                   # any gui/justfile recipe (`just gui` lists them)
#
# Nothing here flashes hardware except what you explicitly forward to `fw` (flash/run) or `hil`
# (the hil* bench recipes).

# On Windows, run recipe lines with cmd.exe (propagates child exit codes); Unix keeps `sh`.
set windows-shell := ["cmd.exe", "/c"]

# The running `just`, so the delegating recipes use the same binary (unquoted: cmd.exe on Windows
# does not understand sh-style quoting).
just := just_executable()

# The shared crates the firmware is built from: `no-std` and `test-firmware-crates` take them.
firmware_crates := "-p tower-protocol -p tower-kv -p tower-net -p tower-radio -p tower-gateway -p tower-shell -p tower-hmi -p tower-strip -p tower-taf -p tower-modules"

# List the available recipes.
default:
    @{{just}} --list


# === Gates ========================================================================================

# The hardware-free gates of both workspaces, the app, the audits and the third-party notices:
# the recipes CI calls, and a real `just fw build example blinky`, which also needs cargo-binutils.
# Needs flip-link, cargo-binutils, cargo-audit, python3 >= 3.11, Node >= 24 with npm, Chrome (the
# UI smoke test) and network access for the advisory DB.
# Run every gate (host, firmware, audit, the app, the notices).
check: check-host check-firmware audit (gui "check") (notices "--check")

# One recipe per step of CI's `host` job, which calls these very recipes. The app's crate (tower-gui)
# is left to `gui check`, the only recipe that compiles Tauri, so `check-host` runs without the
# WebView's system libraries (webkit2gtk and rsvg on Linux).
# Host workspace gates: one version, no dashes, fmt, clippy, tests, the harness and the fuzz targets compile, no_std, rustdoc.
check-host: versions style fmt-check clippy test test-sha2-compact (hil "check") fuzz-check no-std doc

# One version for the release line: the workspace's, the firmware's and the app's npm project's
# (tools/version.py; docs/decisions.md, D23).
# Check that every file that states the version states the same one.
versions:
    python3 tools/version.py --check

# AGENTS.md, "Writing style"; both THIRD-PARTY-NOTICES.md are exempt (tools/style.py).
# Check that no file has an em or en dash.
style:
    python3 tools/style.py

# Check the formatting of the host workspace (`just fmt` applies it).
fmt-check:
    cargo fmt --all -- --check

# The PPK2 power group of the bench harness is behind a feature (`power`), which the plain pass skips.
# Lint the host workspace, -D warnings.
clippy:
    cargo clippy --workspace --exclude tower-gui --all-targets --locked -- -D warnings
    cargo clippy -p tower-hil --all-targets --features power --locked -- -D warnings

# They are a workspace of their own, fuzzed on nightly (`just fuzz`). Checked here on the pinned
# toolchain, a wire or API change that breaks one fails on the day of the change.
# Check that the fuzz targets compile.
[env("CARGO_TARGET_DIR", "target/fuzz-check")]
fuzz-check:
    cargo check --locked --manifest-path fuzz/Cargo.toml --bins --examples

# The firmware builds them only with the SDK's feature set; they must stay no_std on their own.
# Build the crates the firmware uses for the module (thumbv6m), each with its own features only.
no-std:
    cargo build --locked --target thumbv6m-none-eabi {{firmware_crates}}

# `just fw ci` runs the recipes CI's `firmware` job calls one by one; the blinky build also exercises
# the `cargo objcopy` path `just fw flash` uses.
# Firmware workspace gates (fmt, MCU build, RAM budget, clippy, role variants, rustdoc, lists).
check-firmware:
    {{just}} -f firmware/justfile ci
    {{just}} -f firmware/justfile build example blinky

# Vulnerabilities fail; informational warnings (unmaintained, yanked) do not.
# RustSec audit of all three lockfiles (host workspace, firmware, fuzz), npm's of the app's and Node-RED's.
audit:
    cargo audit
    cargo audit --file firmware/Cargo.lock
    cargo audit --file fuzz/Cargo.lock
    cd gui && npm audit --audit-level=moderate
    {{just}} -f gui/justfile flows-audit

# `tower gateway` on its simulated dongle against a real Mosquitto: TLS, logins, client
# certificates, a broker that restarts (tools/mosquitto.py). Needs mosquitto and openssl, so it is
# not part of `check`; CI runs it on Linux.
# Test the MQTT bridge against a real Mosquitto broker (`--keep`: leave the logs behind).
mosquitto *args:
    python3 tools/mosquitto.py {{args}}

# The same dongle and the newest Home Assistant in a container, which has to find the nodes and control them
# (tools/home_assistant.py). Needs Docker Desktop or the like; by hand, after a change of what it is told.
# Test the gateway's nodes in a real Home Assistant (`--keep`: leave it running to look at).
home-assistant *args:
    python3 tools/home_assistant.py {{args}}

# The simulated radio network of crates/sim (docs/firmware/simulation.md) with other random faults in
# every run; `just test` does a dozen of each test. A failing run is named by its number:
# `TOWER_SIM_TRACE=1 just sim 1 <number>` shows all that happened in it.
# Run the simulated radio network `runs` times, from number `first` on.
sim runs="300" first="1000":
    TOWER_SIM_RUNS={{runs}} TOWER_SIM_FIRST={{first}} cargo test --locked -p tower-sim --test chaos --test pairing

# The module computes X25519 with hand-written assembly, which no host test runs: this one does, on an
# emulated Cortex-M0, against RFC 7748 and a plain reference (crates/net/tools/x25519_cm0.py). Needs
# qemu-system-arm, so it is not part of `check`; CI runs it on Linux.
# Test the module's X25519 assembly in QEMU (`--pairs N`, `--seed N`).
x25519 *args:
    python3 crates/net/tools/x25519_cm0.py test {{args}}

# THIRD-PARTY-NOTICES.md lists every crate and npm package the app and the CLI ship, with the
# license texts, firmware/THIRD-PARTY-NOTICES.md what the firmware images contain
# (tools/notices.py). The npm half builds the front end's bundle to see what is in
# it, so it needs the front end's packages (`just gui install`); `check` runs it after
# `gui check`, which installs them.
# Regenerate the third-party notices after a dependency change (`--check`: fail while stale).
notices *args:
    python3 tools/notices.py {{args}}

# Build the host libraries' rustdoc, failing on any warning but a public doc's link to a private
# item: the comments of the code moved out of the CLI (tower-host, tower-mqtt) narrate the
# internals with such links (broken links still fail). Only until the first release: TASKS.md
# T14 removes the allowance and those links.
# Build the host libraries' rustdoc (-D warnings).
[env("RUSTDOCFLAGS", "-D warnings -A rustdoc::private-intra-doc-links")]
doc:
    cargo doc --locked --no-deps --workspace --exclude tower-cli --exclude tower-hil --exclude tower-gui

# The firmware builds SHA-256 with sha2's compact software backend (the `sha2_backend_soft` cfg
# in firmware/.cargo/config.toml), which no other host build exercises: run the pairing kernel's
# tests (RFC 5869, the handshake goldens) on exactly that backend, in a target dir of its own so
# the cfg does not invalidate the main build.
# Run tower-net's tests on the firmware's SHA-256 backend (soft, compact).
[env("RUSTFLAGS", '--cfg sha2_backend="soft" --cfg sha2_backend_soft="compact"')]
[env("CARGO_TARGET_DIR", "target/sha2-compact")]
test-sha2-compact:
    cargo test -p tower-net --locked

# Extra args go to `cargo test`, e.g. `just test -p tower-protocol`. The app's crate is
# `gui check`'s (see `check-host`).
# Run the host workspace tests.
test *args:
    cargo test --workspace --exclude tower-gui --locked {{args}}

# `just fw test` runs this one.
# Run the tests of the shared crates the firmware is built from.
test-firmware-crates *args:
    cargo test --locked {{firmware_crates}} {{args}}

# Apply rustfmt to both workspaces (one root rustfmt.toml covers everything).
fmt:
    cargo fmt --all
    {{just}} -f firmware/justfile fmt


# === Components ===================================================================================

# Build and install the `tower` CLI from this checkout (rebuild it after any wire change).
install-cli:
    cargo install --locked --path cli

# A forwarder, not a `just` module (`mod fw`): inside a module `justfile_directory()` is this one's, which
# would move the firmware's `--remap-path-prefix` flags. `hil` and `gui` below are alike.
# e.g. `just fw examples`, `just fw build example blinky`, `just fw flash app radio_button`.
# Run a firmware/justfile recipe (inside firmware/).
fw *args:
    {{just}} -f firmware/justfile {{args}}

# e.g. `just hil check`. The `bench`, `bench-power` and `bench-full` recipes FLASH the bench.
# Run a hil/justfile recipe (inside hil/).
hil *args:
    {{just}} -f hil/justfile {{args}}

# e.g. `just gui dev`, `just gui check`, `just gui build --bundles app`. Needs Node >= 24 and npm.
# Run a gui/justfile recipe (inside gui/: TOWER Playground).
gui *args:
    {{just}} -f gui/justfile {{args}}


# === Fuzzing ======================================================================================

# The ONE nightly corner of the repo: cargo-fuzz needs nightly rustc flags (`cargo install
# cargo-fuzz --locked` + `rustup toolchain install nightly`). The working corpus grows in
# fuzz/corpus/<target> (git-ignored, created on demand); fuzz/seeds/<target> is the curated seed
# corpus, read but never written. The protocol targets' seeds are made by this tree's own encoders
# (`fuzz-seeds`). A crash lands in fuzz/artifacts/<target>/ and fails the recipe.
# Fuzz one target for `seconds` (default 60), e.g. `just fuzz kv_store 600`.
fuzz target seconds="60": fuzz-seeds
    cargo +nightly fuzz run {{target}} fuzz/corpus/{{target}} fuzz/seeds/{{target}} -- -max_total_time={{seconds}} -timeout=10 -create_missing_dirs=1

# Write a frame, envelope, record and table of every kind into the protocol targets' corpus.
[env("CARGO_TARGET_DIR", "target/fuzz-check")]
fuzz-seeds:
    cargo run --quiet --locked --manifest-path fuzz/Cargo.toml --example seeds -- fuzz/corpus

# Fuzz every target in turn for `seconds` each (default 60); stops at the first crash.
fuzz-all seconds="60":
    {{just}} fuzz protocol_frames {{seconds}}
    {{just}} fuzz protocol_radio {{seconds}}
    {{just}} fuzz protocol_table {{seconds}}
    {{just}} fuzz kv_store {{seconds}}
    {{just}} fuzz shell_kernels {{seconds}}
    {{just}} fuzz radio_kernels {{seconds}}
    {{just}} fuzz net_kernels {{seconds}}
    {{just}} fuzz rules_engine {{seconds}}


# === Mutation testing =============================================================================

# cargo-mutants (`cargo install --locked cargo-mutants`) changes the code of a crate one small
# piece at a time (an operator, a constant returned in place of a result) and runs that crate's
# tests on each change: a mutant no test fails on is code the tests do not hold. It is slow (a
# build and a test run per mutant: about an hour and a half for the eleven crates at 4 jobs), so it is
# not part of `check`; `.github/workflows/weekly.yml` runs it every week. The mutants known to change
# nothing are listed, with the reason, in `.cargo/mutants.toml`. Results land in
# `target/mutants/<crate>/mutants.out/` (`missed.txt`, `caught.txt`, `timeout.txt`, the diffs).
#
# The recipe fails when a mutant SURVIVES (or the tool itself fails). A mutant whose test run
# hangs (an offset that stops advancing loops for ever) is killed by cargo-mutants' timeout: that
# counts as caught, though cargo-mutants' own exit status calls it out. `CARGO_MUTANTS_JOBS`
# sets the parallel jobs (default 4). docs/test-strategy.md, layer 6, has the last results.
# Mutation-test the shared kernels: `just mutants` (all eleven) or `just mutants kv`.
[script("python3")]
mutants *crates="net kv protocol gateway radio shell taf modules hmi strip flasher":
    import os, pathlib, subprocess, sys
    os.environ.setdefault("CARGO_MUTANTS_JOBS", "4")
    survived = False
    summary = []
    for crate in "{{crates}}".split():
        out = pathlib.Path("target/mutants") / crate
        out.mkdir(parents=True, exist_ok=True)
        code = subprocess.run(["cargo", "mutants", "--package", f"tower-{crate}", "--output", str(out)]).returncode
        # 0: every mutant caught; 2: some survived; 3: some test runs timed out (and, possibly,
        # some survived). Anything else is the tool or the unmutated tree failing.
        if code not in (0, 2, 3):
            sys.exit(f"cargo mutants -p tower-{crate} failed (exit status {code})")
        count = lambda name: len((out / "mutants.out" / name).read_text().splitlines())
        caught, missed, timeout, unviable = (count(f"{n}.txt") for n in ("caught", "missed", "timeout", "unviable"))
        summary.append(f"tower-{crate}: {caught + missed + timeout + unviable} mutants, {caught} caught, "
                       f"{timeout} caught by the timeout, {unviable} unviable, {missed} MISSED")
        survived |= missed > 0
    print("\n" + "\n".join(summary))
    if survived:
        sys.exit("surviving mutants: see target/mutants/<crate>/mutants.out/missed.txt (and diff/)")
