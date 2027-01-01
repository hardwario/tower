# tower-cli: rules for agents

The `tower` host CLI: it decodes the firmware's framed console (logs, events, the shell, the TUI);
flashes, erases, resets and identifies the chip over the UART bootloader, or over USB DFU on a Core
Module r1.x (through `crates/flasher`; `src/target.rs` picks the route and reboots a running r1
into DFU through its USB console); sets or clears the production readout protection (`tower
protect` / `unprotect`: RDP level 1 only, both confirmed interactively or by `--yes`; `unprotect`
mass-erases flash and data EEPROM); and is the gateway and MQTT host (`tower gateway`, `tower
nodes`). Its manual is [docs/cli/cli.md](../docs/cli/cli.md), its MQTT API
[docs/cli/mqtt-api.md](../docs/cli/mqtt-api.md).

| In `src/` | |
|---|---|
| `args.rs`, `help.rs`, `duration.rs` | The command line, how its help reads, its times |
| `commands/`, `devices.rs`, `target.rs` | The commands for a board on its cable, and which board is meant |
| `gateway/` | `tower gateway`: its flags, the headless service, the screen. The bridge is `crates/mqtt`, the simulated dongle `crates/hub` |
| `client/` | `tower nodes`, `tower gateway status` and `reboot`: clients of a running gateway, over MQTT |
| `console/`, `ui/` | The console's screen, and what both screens are built from |
| `exit.rs`, `advice.rs` | What each kind of error exits with, and the hint printed below it |

The libraries (`crates/host`, `crates/mqtt`, `crates/flasher`, `crates/hub`) never print and never name an
option of this program: their errors are types, and what to do about one here is said in `advice.rs`.

The MQTT and TLS rules (never rustls, the broker's TLS front end, the access policy, the
contract test of the MQTT API page) are in [crates/mqtt/AGENTS.md](../crates/mqtt/AGENTS.md):
they hold for every change to the bridge, from here too.

## The wire

An installed `tower` is the one thing a build cannot keep in step: after a wire change, reinstall
it (`just install-cli`), or it reports a schema mismatch (a banner naming the device's firmware,
exit 125) against freshly flashed firmware. A stream in which every frame fails its CRC (a
framing difference the tags can't see) is reported once as such.

## The TUIs

Both screens (`src/console/`, `src/gateway/tui/`) are built from `src/ui/` (theme, panes, key bar,
dialogs, feeds, the prompt): draw with its parts, take every colour from `ui::theme`, and put a
part both need there. A key that works is shown in the key bar or in the help, both in the
module's own tables, and in [docs/cli/tui.md](../docs/cli/tui.md). Nothing is told by colour alone.

A change to what a TUI draws changes its snapshots (`src/snapshot.rs`; the frames are in
`src/console/snapshots/` and `src/gateway/tui/snapshots/`): the test of every frame that differs
fails and leaves a `.snap.new` beside its `.snap`. Accept them with `INSTA_UPDATE=always cargo test
-p tower-cli`, then read the `git diff` of the `.snap` files like code: it is the review of the
screen (the text, and the style map under it for colours and attributes). A new pane, dialog or
state gets a frame of its own, at 80x24 too. Keep a frame reproducible: no wall clock in it. The
pictures in `docs/cli/img/` are drawn by the tests: `TOWER_PICTURES=1 cargo test -p tower-cli
pictures`.

## The manuals

`src/manuals.rs` runs every `tower` command line of the repository's pages (`docs/`, the READMEs, the
`AGENTS.md` files) through the CLI's own parser and follows the links between the pages: after
renaming a command, an option or a heading, its failures are the list of what to change.

## Checks

From the repo root (`just check` runs every gate):

```sh
cargo clippy -p tower-cli --all-targets -- -D warnings
cargo test -p tower-cli          # unit tests, the binary's command line, and `tests/network.rs`; no hardware
```

Linux needs `libudev-dev` + `pkg-config`, plus `perl` + `make` + a C compiler for the vendored
OpenSSL. The TLS tests mint a throwaway CA and identities at test time and talk only to
localhost. The tests never open a real serial port; don't flash or attach to a board unless the
user asks.
