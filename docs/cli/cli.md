# tower-cli

Host CLI/TUI for the **HARDWARIO TOWER** console link (`cli/` in the
[hardwario/tower](https://github.com/hardwario/tower) monorepo). The `tower` binary connects to
a TOWER device over the USB serial port and renders the **framed** host↔target protocol
(COBS + CRC + postcard) emitted by the [TOWER firmware SDK](../../firmware): logs, events, and an
interactive shell. (A plain serial monitor shows that link as raw frame bytes; `tower` decodes
it.) It also flashes the device over its UART bootloader and bridges a Radio Dongle's network
to MQTT.

The wire format is shared with the firmware via the [`tower-protocol`](../../crates/protocol)
crate, a path dependency both build from the same source, so the two cannot drift at build
time. A `tower` binary built before a wire change still speaks the old schema: after pulling
a protocol change, rebuild it (see *Install*); a stale binary reports a schema mismatch
(exit `125`) rather than mis-decoding.

## Install

From a checkout of the repository (the usual way while developing firmware), at the repo root:

```sh
cargo install --locked --path cli      # or: just install-cli
```

Or grab the archive for your platform from a `vX.Y.Z`
[release](https://github.com/hardwario/tower/releases) (the one release line of the CLI, TOWER
Playground and the firmware), extract it, and put `tower` on your `PATH`:

```sh
# macOS / Linux
tar -xzf tower-cli-vX.Y.Z-<target>.tar.gz
sudo mv tower-cli-vX.Y.Z-<target>/tower /usr/local/bin/

# verify the download against its checksum and its build-provenance attestation
shasum -a 256 -c tower-cli-vX.Y.Z-<target>.tar.gz.sha256
gh attestation verify tower-cli-vX.Y.Z-<target>.tar.gz --repo hardwario/tower
```

On Windows, extract the `.zip` and put `tower.exe` on your `PATH`. The macOS binary is
universal (Apple Silicon and Intel), signed with HARDWARIO's Developer ID and notarized;
`tower.exe` carries HARDWARIO's Authenticode signature. The TOWER boards' USB serial
bridge is an FTDI chip: Windows Update usually installs its driver, otherwise take the VCP
driver from FTDI. On macOS, an archive downloaded with a browser is quarantined, and Gatekeeper
checks the binary's notarization online before its first run; should it still refuse (offline,
for one), clear the flag with `xattr -d com.apple.quarantine /usr/local/bin/tower` (archives
fetched with `curl` or `gh` are not quarantined).

To have Tab complete `tower`'s commands, options and file names, load its script when your shell
starts (`tower completion --help` has fish and PowerShell):

```sh
eval "$(tower completion zsh)"       # in ~/.zshrc, after compinit
eval "$(tower completion bash)"      # in ~/.bashrc
```

On Linux, the serial ports belong to the `dialout` group (`uucp` on Arch). Join it once and log
out and back in, or every open fails with "Permission denied":

```sh
sudo usermod -aG dialout $USER
```

A `tower` binary talks only to firmware built from the same source: every frame carries a schema
tag of the wire types, and a mismatch is refused (exit `125`). Each release therefore also ships
`tower-firmware-vX.Y.Z.zip`, the product firmware of the same commit for `tower flash`
(the radio nodes `radio_button.bin`, `radio_climate.bin`, `radio_motion.bin`,
`radio_sensor.bin`, `radio_actuator.bin` and `radio_thermostat.bin` for the Core Module r2, the gateway
`radio_gateway.bin`, and `blinky.bin`); to build
firmware yourself with a release binary, build it from the release's tag (`git checkout
vX.Y.Z`). `tower --version` prints the tags it speaks.

| Platform | Target |
|----------|--------|
| Linux x86_64 | `x86_64-unknown-linux-gnu` |
| Linux ARM64 | `aarch64-unknown-linux-gnu` |
| Linux ARMv7 (Raspberry Pi) | `armv7-unknown-linux-gnueabihf` |
| macOS (Apple Silicon and Intel) | `universal-apple-darwin` |
| Windows x86_64 | `x86_64-pc-windows-msvc` |

## Usage

```sh
tower --help          # all commands
tower --version       # print the tower-cli version
tower                 # open the TUI console on the detected device (bare, no subcommand)
```

The streaming commands render the framed link to stdout:

```sh
tower logs                        # decoded logs + print! output
tower logs --color never          # force plain output (--color auto|always|never)
tower events                      # structured key=value events
tower exec "system status"        # run one shell command, print its reply, exit
tower exec "export" --timeout 30s # let the board be silent for longer (default 7s)
tower logs --no-reconnect         # exit when the link drops instead of retrying
```

The interactive commands:

```sh
tower                             # bare: open the TUI console (same as `tower console`)
tower console                     # full-screen TUI: logs + events + shell in one view
tower console --reset             # NRST-pulse the device on connect to see it boot
tower shell                       # line-based interactive shell (e.g. `system settings print`)
tower shell --reset               # restart the board first, and wait until it is up
tower complete "sys"              # ask the board to complete a partial command line
```

A time is a number with its unit (`500ms`, `30s`, `2min`, `1h`) in every option that takes one.

The two full-screen interfaces, `tower console` and `tower gateway`, have a page of their own:
[tui.md](tui.md) (the panes, the keys, pictures).

And for transport debugging:

```sh
tower monitor                     # dump decoded frames as they arrive
tower monitor --hex               # dump every raw received byte as hex
```

Colors default to **auto**: on when stdout is a terminal and `NO_COLOR` is unset,
off when piped or redirected. The first device open is always fatal (a bad `--device`
exits non-zero rather than retrying). Once the board was there, a lost link is opened again when it
comes back: the same board, known by its USB serial number, also in another socket and under another
port name; a port without a serial number by its name. `--no-reconnect` turns that off: the command then
exits `1` when the link drops.

The board is named with `-d`/`--device`, after the command that opens its port (`tower logs -d
/dev/ttyUSB0`). Without it `tower` takes the one board connected
(`tower gateway` the one Radio Dongle among several boards); with several it lists them and asks
which one, saying what each runs. A script (no terminal to ask on) gets an error naming them instead.
List what's connected with `tower devices`, the boards before the computer's other ports: the path
first, then what it is (a TOWER board is recognised by its USB serial number) and that serial
number. A port marked `Not USB` is the computer's own or a Bluetooth one, never a board on its cable:

```
/dev/cu.usbserial-2110           Core Module     hio-core-module-2416969388
/dev/cu.usbserial-2120           Radio Dongle    bc-usb-dongle-r1.0-6435252593b5
/dev/cu.Bluetooth-Incoming-Port  Not USB
```

`tower devices --ask` asks each board which firmware it runs, all of them at once (it takes up to
some four seconds for a board that does not answer). A port that a running gateway or a console
holds is said to be in use:

```
/dev/cu.usbserial-2110  Core Module     radio_climate v1.2.0, node 0x5a1f0c27 of gateway 0x3b9e7d10
/dev/cu.usbserial-2120  Radio Dongle    in use by another program (a running gateway, a console)
/dev/cu.usbmodem1201    Core Module r1  blinky v1.2.0
```

For a program, `tower devices --json` prints the same as a list of objects: `port` (what `-d` takes),
`kind`, `usb_serial`, and with `--ask` what the board says (`firmware`, `firmware_version`, `role`,
`addr`, `gateway`, `nodes`), or why it says nothing (`problem`).

On macOS each port appears once, as its `/dev/cu.*` call-out node (the `/dev/tty.*` dial-in
twin is hidden). A Core Module r1.x (the 2016 board, no USB-UART bridge) shows up as its
firmware's own USB CDC console (`Core Module r1`, serial `hio-core-module-r1-<uid>`), and an STM32
in its USB DFU bootloader as `dfu:<location>  STM32 DFU`; `-d dfu:<location>` picks it for the
bootloader commands below.

### Command history

The console, the shell pane of `tower gateway` and `tower shell` share one command history that
survives restarts: Up and Down walk it (Down past the newest gives back the line you were typing),
and Ctrl-R searches it. In the full-screen interfaces, while searching, type words that must all
appear in a command, in any order and any case; Ctrl-R or Up steps to older matches, Down back to
newer ones, Enter runs the match, Left/Right/Home/End/Tab take it into the line for editing, and
Esc (or Ctrl-G) gives back the line from before the search (`tower shell` searches with its line
editor's own Ctrl-R). The newest 1000 commands are kept, readable by you only, in `history` of the
data folder shared with TOWER Playground: `~/.local/share/com.hardwario.tower/history` (Linux;
`$XDG_DATA_HOME` if set), `~/Library/Application Support/com.hardwario.tower/history` (macOS) or
`%LOCALAPPDATA%\com.hardwario.tower\history` (Windows); `TOWER_DATA_DIR` moves the whole data
folder. Set `TOWER_HISTORY_FILE` to use another file, or to an empty value to keep no history on
disk.

### Gateway & MQTT bridge

With a Radio Dongle running the `radio_gateway` firmware, `tower gateway` bridges
its radio network to MQTT: a full-screen TUI by default, or headless with `--service`. It
hosts an embedded MQTT broker unless pointed at an external one:

```sh
tower gateway                       # TUI + embedded broker on 127.0.0.1:1883 (anonymous)
tower gateway --service             # headless: MQTT is the only interface, logs to stderr.
                                    #   Ctrl-C or SIGTERM ends it in order (exit 0); it exits 1
                                    #   if the bridge dies, for Restart=on-failure
tower gateway --broker 0.0.0.0:8883 --broker-tls-identity broker.p12
                                    # embedded broker on every interface, over TLS; needs a
                                    #   login: --mqtt-user (or TOWER_MQTT_USER) +
                                    #   TOWER_MQTT_PASSWORD, and TOWER_BROKER_TLS_PASSWORD
tower gateway --mqtt host:1883      # use an existing broker instead of hosting one
                                    #   (--mqtt-user + TOWER_MQTT_PASSWORD for auth)
tower gateway --mqtt mqtts://host   # the same over TLS (port 8883; --mqtt-ca for a private CA)
tower gateway --prefix tower/       # MQTT topic prefix (default tower/)
tower gateway --home-assistant      # Home Assistant on the same broker finds the nodes by itself
                                    #   (docs/cli/mqtt-api.md, section 7)
tower gateway --reset               # NRST-pulse the dongle on attach (clears its RAM queue)
tower gateway --simulate            # no hardware: a simulated dongle with a node of each kind
                                    #   (--simulate=FILE: a scenario, docs/gui/simulate.md)
```

**Broker access.** The embedded broker's access policy depends on where it listens
(`--broker ADDR:PORT`; default `127.0.0.1:1883`, or `127.0.0.1:8883` with TLS):

| Bind address | Login | TLS | Result |
|--------------|-------|-----|--------|
| loopback (`127.0.0.0/8`, `::1`) | none | either | **anonymous**, by design |
| loopback | set | either | login enforced |
| anything else (incl. `0.0.0.0` / `::`) | none | either | refused |
| anything else | set | on | login enforced, over TLS |
| anything else | set | off | refused; with `--broker-allow-plaintext`: served, with a warning |

*Login* is `--mqtt-user` (or `TOWER_MQTT_USER`) plus the password, preferably from
`TOWER_MQTT_PASSWORD` (argv is visible in `ps`); every client then needs the same login. *TLS*
is `--broker-tls-identity` (below). On **loopback** any local user or process on the machine
can control the gateway: list/rename/remove nodes, read node AES keys (`nodes show --keys`,
`nodes export`), run remote shell commands, just as anyone who can open the dongle's serial port
could; TLS
does not change that (it protects the network path, and loopback has none). Off loopback,
the login and all traffic, node keys included, would otherwise cross the network in clear
text, so TLS is required too; `--broker-allow-plaintext` accepts clear text explicitly (for a
segment you trust) and says so at startup. Alternatively keep the broker on loopback and
reach it through an SSH tunnel or VPN, or bridge to an external broker with `--mqtt`. An
MQTT user without a password is an error; an exported `TOWER_MQTT_PASSWORD` without a user is
ignored. If the broker port is already taken, `tower gateway` fails instead of silently
talking to whatever owns it; with a wildcard bind its own client connects via loopback.

#### MQTT over TLS

**Clients** (`tower nodes`, `tower gateway status`, and `tower gateway --mqtt` itself) use TLS with
`--mqtt mqtts://HOST[:PORT]` (default port 8883), or `--mqtt-tls` with a plain `HOST[:PORT]`:

| Flag / env | Meaning |
|------------|---------|
| `--mqtt mqtts://HOST[:PORT]`, `--mqtt-tls` | MQTT over TLS (default port 8883); `mqtt://` or no scheme is plain MQTT (1883) |
| `--mqtt-ca <PEM>` | trust this CA (a PEM file; may hold several certificates) on top of the OS roots |
| `--mqtt-client-identity <P12>` | client certificate + key for mutual TLS (PKCS#12) |
| `TOWER_MQTT_CLIENT_IDENTITY_PASSWORD` | its password (environment only, never a flag) |

The OS root store is always trusted, so a broker with a public certificate needs no flags.
The broker's certificate must name the host given to `--mqtt` (a DNS name or an IP address in
its subject alternative names): the check is always on, and there is no switch to turn it
off; for a self-signed broker, pass its CA with `--mqtt-ca`. A TLS failure is reported with
what to check (untrusted certificate, name mismatch, a plain port, a missing client
certificate), also while `tower gateway` is still waiting for its first connect. A login
sent over plain MQTT to a host other than `localhost` / a loopback address gets a one-line
warning (not a refusal: the broker may sit on a segment you trust).

**The embedded broker** serves TLS with `--broker-tls-identity <P12>`: a PKCS#12 file holding
the server certificate (with its chain) and private key, its password in
`TOWER_BROKER_TLS_PASSWORD`. The file is checked and loaded once, at startup: a new
certificate takes a restart. The port then speaks TLS only.

The port, with TLS or without, is a front end of the gateway's own that hands each connection to the
broker behind it, on a plain listener on `127.0.0.1` (a free port, announced at startup) that enforces the
same login. A client that connects and has not logged in after 10 s is closed and holds up no one else: at
most 32 TLS handshakes are in flight and 64 connections open at once, and a connection past either
limit is closed right away. The bridge's own MQTT client connects to the listener behind, so the
certificate does not have to cover `localhost` and
the bridge keeps its link whatever the network sends the public port. The embedded broker does
not request client certificates (authentication is the login; for mutual TLS use an external
broker), and a peer that keeps the handshake or connection slots full keeps new TLS clients
out while it does so (sessions already open, and the bridge itself, keep working). On a
network you don't control, firewall the port to the clients you expect, or put a hardened
broker in front (`--mqtt`).

A self-signed setup with OpenSSL 3 (a private CA, and a broker certificate for every name
and address clients will dial; keep it at 825 days or less, macOS refuses longer-lived TLS
server certificates even from a private CA):

```sh
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 3650 \
  -keyout ca.key -out ca.pem -subj "/CN=TOWER gateway CA" \
  -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign,cRLSign"
openssl req -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes \
  -keyout broker.key -out broker.csr -subj "/CN=gateway.local"
cat > broker.ext <<'EXT'
subjectAltName = DNS:gateway.local, IP:192.168.1.5
extendedKeyUsage = serverAuth
keyUsage = critical, digitalSignature
basicConstraints = critical, CA:FALSE
EXT
openssl x509 -req -in broker.csr -CA ca.pem -CAkey ca.key -CAcreateserial -days 825 \
  -extfile broker.ext -out broker.pem
openssl pkcs12 -export -inkey broker.key -in broker.pem -certfile ca.pem -out broker.p12
                                        # asks for the export password
```

Then, on the gateway host and on a client machine:

```sh
export TOWER_MQTT_USER=ops TOWER_MQTT_PASSWORD='...'    # the login the broker enforces
export TOWER_BROKER_TLS_PASSWORD='...'                  # the broker.p12 export password
tower gateway --service --broker 0.0.0.0:8883 --broker-tls-identity broker.p12

# on a client, with the same login exported
tower gateway status --mqtt mqtts://gateway.local --mqtt-ca ca.pem
```

Keep `ca.key` and `broker.key` private (`broker.p12` contains the key too); clients only need
`ca.pem`.

The MQTT topic tree (under `--prefix`) is the gateway's public API; every topic, payload and
RPC op is documented in the [MQTT API reference](mqtt-api.md). Rules for clients
writing to it:
commands (`gateway/cmd`, `nodes/{addr}/shell/req`) must not be retained (one published retained
runs once, on its live delivery; the copy the broker replays later is ignored and cleared); request ids must be 1-64 characters of `[A-Za-z0-9_.-]` (a uuid), and a
QoS-1 redelivery of a recent id is dropped; RPC responses arrive on `gateway/rsp/{id}`, so
subscribe once to `gateway/rsp/+` and match the id. Only nodes in the gateway's registry
are ever published; at startup the gateway drops downlinks a previous `tower gateway` left
queued on the dongle (their replies could not be matched).

#### The commands of a running gateway

The **client** commands talk to a running gateway over MQTT; `<node>` is its `0xHHHHHHHH` address or
its name:

```sh
tower gateway status [--json]                # how the gateway is; exits 4 when it is not online
tower gateway reboot                         # restart its dongle, wait until it is back

tower nodes list [--json]                    # the gateway's nodes
tower nodes show <node> [--keys] [--json]    # one node (--keys: its AES key and counter floors)
tower nodes add [--window 60s] [--name N]    # pair over the air (hold the node's button 5 s)
tower nodes add --cable [-d <PORT>] [--name N]   # pair the node on this computer's USB cable
tower nodes rename <node> <name>
tower nodes remove <node>
tower nodes renew-key <node> [--timeout 10min] [--no-wait]    # a new link key, over the air
tower nodes values <node> [property] [--json]                 # what it reports, what can be set to what
tower nodes watch [node] [--json | --csv]                     # what the nodes report, as it comes
tower nodes set <node> <property> <value> [--timeout 10min] [--no-wait]  # done when the node reports it
tower nodes shell <node> "<line>" [--ttl 6h] [--timeout 10min] [--no-wait]  # a command on the node
tower nodes queue <node> [--json]            # the commands on their way to it
tower nodes unqueue <node> [REF]             # take back what it has not got yet: one, or all
tower nodes export <file>                    # every node with its key, to move them to another dongle
tower nodes import <file>
```

They share the options that say where the gateway is, which a shell can hold as well:

| Flag | Environment | Meaning |
|------|-------------|---------|
| `--mqtt HOST[:PORT]` | `TOWER_MQTT` | the broker the gateway bridges to (`localhost`); `mqtts://HOST` with TLS |
| `--mqtt-ca <PEM>` | `TOWER_MQTT_CA` | *MQTT over TLS* above |
| `--mqtt-user`, `--mqtt-password` | `TOWER_MQTT_USER`, `TOWER_MQTT_PASSWORD` | the login, if the broker wants one |
| `--prefix` | `TOWER_MQTT_PREFIX` | the gateway's topic prefix (`tower/`) |

`tower gateway` itself reads the login and the prefix from there too, but not the broker: whether it
hosts one or joins another is said on its command line.

Who is on the cable is checked: `tower gateway` at a node, or `nodes add --cable` at a gateway, exits
`126`. What a command could not do is an `error:` line on stderr, with a `hint:` line below it where an
option or a command helps.

**Values.** `tower nodes values <node>` lists every property the node has reported, with its age,
and what each one that can be set takes; with a property it prints the bare value alone:

```sh
tower nodes values lamp
# PROPERTY            VALUE      AGE  TAKES
# power-relay         off       12 s  on or off
# strip-color         #00ff00  3 min  #RRGGBB
# temperature/system  21.5 °C   12 s
# heartbeat           900 s    3 min  60 to 86400 s, whole
tower nodes values lamp power-relay                # off
tower nodes set lamp power-relay on                # power-relay on
```

An app of one's own needs nothing here: its node describes itself ([taf.md](../firmware/taf.md)), once per
firmware, and the bridge keeps what it learned in `tables/` of the data folder (*Command history* says where
that is). Until the description has arrived, a few seconds after the node is first heard, its values are
not shown and a set is refused with that reason.

`tower nodes set` checks the property and the value itself (exit `1`), then waits until the node
reports the new value: at once from a listening node, after its next wake from a sleeping one.
`--timeout` is how long (default 2 min, then exit `124`; the gateway keeps the value for up to an
hour), `--no-wait` sends it and leaves. A value that the node does not take ends the command with its
reason and exit `3`, one that the gateway cannot bring to it with exit `1` or `124`. A node
without the module a value is for (`signal-relay` without a Relay Module) never confirms it. What could
cut the radio link (`band`, and the node's own `addr`) is set over its USB cable only, not in the remote
shell either; pairing over the cable sets the node's band to the gateway's.

`tower nodes watch` prints every value and event (a button, a motion) when it is reported, of all
the nodes or of one, until Ctrl-C; it goes on after the broker was away. `--csv` writes them for a
spreadsheet, `--json` one object per line for a program:

```sh
tower nodes watch
# 02:31:06  hall          button                  click
# 02:33:52  hall          temperature/climate     22.84 °C
tower nodes watch hall --csv > hall.csv
# time,addr,name,type,property,value,unit
# 2026-12-31 02:33:52,0x0000ab12,hall,state,temperature/climate,22.84,°C
```

Its `type` is `state`, `setting` or `event`.

**A command on a node.** `tower nodes shell <node> "<line>"` prints what the node answers, as `tower
exec` does on the cable. A listening node runs the line at once; for a sleeping one it waits on the
gateway until the node wakes, for an hour unless `--ttl` says otherwise. `--timeout` is how long `tower`
waits (exit `124`); `tower nodes queue` shows what is on its way meanwhile, and `tower nodes unqueue`
takes it back.

**A new key.** `tower nodes renew-key <node>` replaces the key the node shares with the gateway,
without pairing it again: whoever got hold of the old key can no longer read the node or speak for
it, and does not get what was recorded before the last renewal. It waits until the node has the new
key: about 2 s for a listening node, for a sleeping one until its next uplink (`--timeout`, default 2
min, then exit `124`; the gateway goes on asking the node all the same). The node works meanwhile. A
copy of the old key (`nodes show --keys`) is of no use after it. The gateway does the same by itself
when a key is 30 days old (its `key-renewal` setting, `system settings set key-renewal=<days>` on its
console, `0` = never); the command is for a key you do not trust any more.

**Pairing over the air.** `tower nodes add` opens the gateway's window; then hold
the node's button for 5 s (BOOT on a Core Module r1; a node with a screen has *Pair* in its
menu): its LED blinks fast while it looks for the gateway, and stays on for 2 s when it is
paired. On success
it prints the node, `paired 0x0000ab12`. A listener learns nothing from the exchange; an active
attacker during the window is not detected, so where that matters pair over the cable (`nodes
add --cable`) instead. A window that nobody joined ends with exit `124`. The node keeps the new key only once the gateway acknowledges
its first uplink under it, so a lost handshake frame leaves it unpaired (another hold
retries) rather than half-paired. A paired node whose gateway forgot it (removed, wiped,
replaced), or one moving to another gateway, pairs again the same way: remove it on its gateway
first (`tower nodes remove <node>`; OTA pairing never re-keys a registered address), open a
window, then hold the button. Its old pairing stays in force unless the new one commits. While
its gateway still answers, the hold does nothing; the power-up gesture pairs it then
([taf.md](../firmware/taf.md)). A join that the gateway reports after the command has given up is
logged and published, not dropped.

**Moving the nodes to another dongle** (a replacement, or this one after a factory reset), without
pairing every one again:

```sh
tower nodes export nodes.json     # at the old dongle, just before the move
tower nodes import nodes.json     # at the new one
```

The new dongle has to take the place of the old one exactly: a node sends to one address, on one band
and channel, and no gateway can tell it another. `import` compares them and says what to set on the new
dongle's USB console first (its `addr`, `band` or `channel`, then a restart). The file holds
each node's key (it is written readable by you alone, and never over another file) and its two counter
floors: `tx_floor`, the gateway's own transmit counter, above everything it sent, and `rx_floor`, the
node's last counter it accepted. The CCM nonce is `src ‖ counter`, and the counter belongs to the
gateway, not to the key: without the floor a gateway at the same address would repeat the key's old
nonces. So the floors are a snapshot for the moment of the move: let the old gateway send nothing more
after the export, and do not keep the file as a backup. A node whose gateway has lost its counter
history is left out of the file; pair it again. `import` leaves a node as it is when the gateway has it
already. What moves one key alone is `tower nodes show <node> --keys` and the `node_add` request of the
[MQTT API](mqtt-api.md) ([security-model.md](../security-model.md) has the reasons).

### Exit codes

`tower` follows a small, stable exit-code contract so scripts and CI can branch on
the cause of a failure:

| Code | Meaning |
|------|---------|
| `0`  | done |
| `1`  | tool error: I/O (a port that fails in the middle of a command, a link of `logs` or `events` lost under `--no-reconnect`), a bad file, an answer that came in part; also what the gateway refuses, `flash` and `erase` refusing a readout-protected board, and `protect` and `unprotect` not confirmed |
| `2`  | usage error (bad arguments) |
| `3`  | the command reached the device and failed there: its shell refused it or could not do it (`exec`, `nodes shell`), or the node did not take the value (`nodes set`); the reason is on stderr |
| `4`  | the gateway is not online: the bridge does not run, or its dongle does not answer |
| `124`| no answer in time: from a board, a node or the gateway; also a pairing window nobody joined |
| `125`| protocol mismatch: the device was built from another checkout (its frames carry another schema tag), or the gateway speaks another MQTT schema; rebuild `tower` and the firmware from the same checkout |
| `126`| wrong firmware: `tower gateway` at a node, or `nodes add --cable` at a gateway |

An answer that arrives but is missing chunks (or runs past 256 KiB without ending, or, from
`nodes shell`, stops halfway) exits `1`, not `124`: the device *did* answer, the output just can't
be trusted. Likewise a port
that errors out (unplugged mid-command) is `1`: `124` strictly means a live link on which
the device stayed silent. `125` is deliberately distinct so CI can
detect the schema-mismatch failure mode (stale `tower` binary vs. freshly flashed firmware)
instead of misreading it as a timeout.

### Protocol mismatch detection

Every console frame carries a 16-bit **schema tag** (`CONSOLE_TAG`) in its header, derived at
compile time from the whole console schema (every message type with its payload, the management
records); every radio envelope carries `RADIO_TAG` the same way. A device built from another
checkout than this `tower` puts another tag in every frame, so each one is refused before its
payload is read (postcard would otherwise decode it into silently wrong values). The tag is a
hash: it can't say which side is older, so the advice is always to rebuild both from the same
checkout (`just install-cli`, then reflash).

A mismatch is handled the same way everywhere: the banner on stderr (both tags, and the
device's firmware name and version, read best effort from its `Hello`), exit code `125` for
`exec`, `shell --reset`, `complete`, `tower gateway` and `nodes add --cable`, and no
interpretation of the device's frames: `logs`/`events` and the TUI count them as undecodable
until frames with this build's tag arrive (the device reflashed from this checkout). The
`hello:` line `tower logs` prints shows the schema tag, `system status` shows both tags
on the device side (`wire: console 0x… radio 0x…`), and `tower gateway status` the bridge's.

A change of the **framing** itself (header layout, COBS, CRC) is not covered by the tags: such a
device's frames all fail their CRC. When many frames in a row fail their CRC and none passes,
`tower` says so once: `every frame fails its CRC: likely a different framing (an older or newer
checkout); rebuild both`.

## Flashing firmware

`tower` can program the device's STM32L0 over its UART bootloader (toggling
NRST/BOOT0 through the USB-UART bridge), so a separate flashing tool isn't
needed. A Core Module r1.x has no bridge; `flash`, `erase`, `chip` and `reset` reach it through
the STM32's USB DFU bootloader instead (see [Core Module r1](#core-module-r1-usb-dfu)). The
bootloader engine is the [`tower-flasher`](../../crates/flasher) library:

```sh
tower flash firmware.bin     # erase, write, verify, then reset into the app
tower flash firmware.bin --no-verify --no-run
tower erase                  # erase the whole flash, reset into the app
tower reset                  # reset into the application
tower reset --bootloader     # reset into the system bootloader
tower chip                   # chip id + family, readout protection, bootloader version, commands
tower protect                # production lock: readout protection (RDP level 1), asks first
tower unprotect              # remove it: ERASES flash + data EEPROM, asks for "erase" first
```

`tower chip` is read-only: it enters the
bootloader, reads `Get ID` and `Get`, probes the readout protection with one Read Memory, then
resets back into the application on every path. The data goes to stdout, status lines to
stderr; `-v` prints the bootloader connect diagnostics (as for `flash` / `erase`):

```
Device  : /dev/ttyUSB0 @ 115200 baud, 8E1
Chip id : 0x447 (STM32L07x/L08x (e.g. STM32L083CZ))
Readout : not protected                  (or: Readout : protected (RDP level 1))
BL ver  : 3.1
Commands: 0x00 0x01 0x02 0x11 0x21 0x31 0x44 0x63 0x73 0x82 0x92
```

The `Commands` line is what the bootloader implements, the same at every protection level.
`tower monitor --hex` dumps every received byte.

Firmware must be a raw `.bin` (convert an `.elf` with `rust-objcopy -O binary in.elf out.bin`
from cargo-binutils, or `arm-none-eabi-objcopy`; `just fw build` does it for you). The device is auto-detected when
exactly one USB serial device is present; otherwise pass `--device`.

### Core Module r1 (USB DFU)

The first Core Module (r1.x, 2016) has no USB-UART bridge: its STM32's USB pins go straight to
the connector, next to a BOOT and a RESET button. Build its firmware with the SDK's
`core-module-r1` feature (`TOWER_FEATURES=core-module-r1 just fw build app <name>`): the console
then runs over USB CDC, and the board is flashed through the ROM bootloader's USB DFU interface
(`0483:df11`, ST AN3156):

- **A board running TOWER r1 firmware** needs nothing: `tower flash` sees its USB console,
  reboots it into the DFU bootloader (the firmware mirrors the r2 reset circuit on the console's
  control lines) and flashes it there. Getting there from the application erases the start of the
  application (the STM32L083's bootloader, started from the application, returns to it while the
  flash holds one), so only the commands that rewrite the flash do it: `flash`, `erase` and
  `reset --bootloader` (which says so); `tower chip` asks for the buttons instead. `tower reset`
  and `--reset` work on that console too; the board re-enumerates on every reset, and
  `tower` waits for its port and opens it again (`exec --reset` and `shell --reset` too).
- **Any other board** (blank, other firmware): hold BOOT, press and release RESET, release BOOT.
  The DFU bootloader is then picked without `-d` when it is the only one attached
  (`-d dfu:<location>` otherwise, as `tower devices` lists it).

`tower flash` leaves DFU into the new application when it is done (`--no-run` stays). `tower erase`
and a failed flash leave the board in the bootloader, ready for the next `tower flash`; `tower
chip` prints the flash layout instead of a chip id (DfuSe has none) and leaves the board in DFU.
`tower reset` on a DFU bootloader starts the application. A 94 KB image takes ~30 s, a 174 KB
one ~55 s (the 128-byte pages are erased one request at a time), a full erase ~21 s. Readout protection is never changed over USB DFU: `tower protect` / `unprotect` need
the UART bootloader, and a protected r1 is refused by `flash` / `erase`.

Access: macOS needs nothing; Linux needs a udev rule for `0483:df11` (on a permission error the
CLI prints one); Windows needs the WinUSB driver bound to the DFU device (e.g. with Zadig).

### Readout protection (production units)

Dev boards stay **open**. For a production unit, `tower protect` sets the STM32L0's **readout
protection to level 1**: from then on neither the UART bootloader nor a debugger (SWD) can read,
write or erase the flash (the firmware) or the data EEPROM (radio keys, pairing, settings, TX
counters), while the application keeps running from flash. `tower flash` and `tower erase`
refuse such a board up front:

```
[tower] error: this board is readout-protected; `tower unprotect` erases it (flash + EEPROM) so it can be re-flashed; it must then be re-paired
```

(exit `1`, the tool-error code; the message is the way to tell it apart). Level 2, which is
permanent (no SWD, no bootloader, no way back), is never set by this tool, and it has no
option-byte writes at all.

The way back, `tower unprotect`, **mass-erases the whole flash AND the data EEPROM** (that is
what the chip does when leaving level 1; RM0367 3.4.1): the node loses its firmware, radio keys,
pairing, settings and TX counters, and must be re-flashed and re-paired. On a board that is not
protected it does nothing (and erases nothing).

Both commands explain what they do and ask first: `tower protect` wants `yes`, `tower unprotect`
wants the word `erase`. `--yes` skips the question (for a scripted production line); without it,
a stdin that is not a terminal is refused before the port is touched. Afterwards they read the
state back in a new bootloader session and print it as the `Readout :` line (stdout), like
`tower chip`.

**Production provisioning** (flash, verify, pair, then lock):

```sh
tower flash app.bin                  # erase, write, read-back verify, start
tower exec "system status"           # the unit's functional check
tower nodes add --cable -d <PORT>    # pair it with the gateway (or over the air: `tower nodes add`)
tower protect                        # RDP level 1, read back: "Readout : protected (RDP level 1)"
# power-cycle the unit once (unplug USB): after RDP level 1 is set through the bootloader the
# STM32L0 runs the application only after a power-down (RM0367 3.4.1)
tower chip                           # optional: "Readout : protected (RDP level 1)"
```

**Field re-flash** of a protected unit:

```sh
tower unprotect                      # type "erase": flash + data EEPROM wiped, "Readout : not protected"
tower flash app.bin                  # re-flash
tower nodes add --cable -d <PORT>    # re-pair (new key; the default `auto` address is
                                     #   UID-derived and comes back, custom settings do not)
tower protect                        # lock it again before it goes back out
```

If `protect` reports that the bootloader acknowledged but the read-back still finds the chip
open, a debugger was most likely attached since power-on (the option bytes then load only on a
power-on reset, RM0367 3.4): power-cycle the board (USB and any SWD probe) and run `tower chip`.
If the application does not come back after a bootloader session on a protected board,
power-cycle it as well.

## Build from source

The crate is a member of the repository's host workspace. Its console session, the MQTT bridge and the
simulated dongle are libraries it shares with the desktop app, TOWER Playground (`crates/host`,
`crates/mqtt`, `crates/hub`), so the app runs the same bridge. The toolchain is pinned by the repo-root
`rust-toolchain.toml` (rustup installs it). On Linux the `serialport` dependency
needs libudev, and OpenSSL (the TLS stack of the MQTT links there) is built from source and
linked statically, which needs perl, make and a C compiler (macOS and Windows use the OS TLS
stack):

```sh
sudo apt-get install -y libudev-dev pkg-config perl make gcc   # Debian/Ubuntu
cargo build --release -p tower-cli               # at the repo root; binary at target/release/tower
cargo test -p tower-cli -p tower-host -p tower-mqtt   # no hardware needed
```

### Tests

The tests of the CLI and of its libraries need no board and no broker. Besides the unit tests (those of
the console session are in `crates/host`), the tests of the binary's command line (`tests/cli.rs`) and
those of `tower nodes` against a whole gateway on its simulated dongle (`tests/network.rs`), they hold
what an integrator relies on:

- **The MQTT API** (`cargo test -p tower-mqtt`). [mqtt-api.md](mqtt-api.md) is read as data
  (`crates/mqtt/src/engine/tests/contract.rs`): its topic table, its field tables, its JSON
  examples, its RPC, error and property tables and the limits it states are compared with what
  the bridge subscribes to, publishes (and retains), accepts and answers in a scripted session.
  The page and the code change together, or a test fails and names the row.
- **The TUI frames** (`cargo test -p tower-cli`). Both screens are drawn into ratatui's test
  backend at several terminal sizes and compared with the committed snapshots
  (`src/console/snapshots/`, `src/gateway/tui/snapshots/`): the screen as text, and a map of every
  cell's colours and attributes with its legend. A frame that changed fails its test and leaves a
  `.snap.new` next to its snapshot:

  ```sh
  INSTA_UPDATE=always cargo test -p tower-cli   # accept the changed frames
  git diff -- '*.snap'                          # and review them like code
  TOWER_PICTURES=1 cargo test -p tower-cli pictures   # redraw docs/cli/img/
  ```
