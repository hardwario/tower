# TOWER security model

This document describes what the TOWER stack protects, against whom, how, and what it does not
protect. It is written for an external security reviewer and for anyone changing
security-relevant code. Reporting a vulnerability is covered by [SECURITY.md](../SECURITY.md).

Status: 2027-01-01. Everything in section 4 runs on real boards. On the bench, on EU 868 and US 915:
pairing over the air and over the cable, commands and reports, key renewals with either end restarted
in the middle. On EU 868 also an attacker in range: a third board without a key, which replays, forges
(swapped addresses included), sends noise and makes up acknowledgements
([results](firmware/results/2026-12-31.md)). Not run on the air: an active attacker inside an open
pairing window (residual risk 1), an attacker on US 915 (residual risk 8), and more than three boards
at once.

## 1. System and trust boundaries

```
  push-button / sensor node                Radio Dongle (gateway firmware)          gateway host
  ┌──────────────────────┐   sub-GHz RF   ┌──────────────────────┐   USB serial  ┌────────────────────────┐
  │ firmware/ (tower SDK) │ ◀────────────▶ │ firmware/ (gateway)   │ ◀───────────▶ │ cli/ `tower gateway`    │
  │ STM32L083 + SPIRIT1   │  AES-128-CCM   │ node registry, queue  │  framed       │ MQTT bridge + broker    │
  └──────────────────────┘                └──────────────────────┘  console      └────────────────────────┘
          ▲  USB console (physical access)                                              ▲  MQTT (loopback or LAN)
          │                                                                              │
     an operator with a cable                                                   local processes, LAN clients
```

| Boundary | Protected by | Trust assumption |
|---|---|---|
| Radio (node to gateway) | AES-128-CCM per node key, replay lanes, counters | the air is hostile |
| USB console (any board) | nothing cryptographic | whoever holds the cable is trusted |
| The app's Node-RED to other programs | a token on the editor, a guard against web pages | the user's flows are trusted with the user's account |
| Gateway host to MQTT clients | broker policy (loopback anonymous, else login + TLS) | loopback = every local process is trusted |
| Physical board (SWD, ROM bootloader) | optional readout protection (RDP level 1) | without RDP, holding the board = holding its keys |
| Build and release pipeline | pinned toolchain and actions, lockfiles, attestations | GitHub and crates.io are trusted infrastructure |

## 2. Assets

- **Per-node link keys** (AES-128): one per node, stored in the node's and the gateway's data
  EEPROM. Whoever has a node key can read and forge that node's traffic.
- **TX counters**: the CCM nonce is `src ‖ counter ‖ bulk_index ‖ 0x0000`, so a counter that ever
  repeats under the same key is a full CCM break (keystream and tag forgery). Counter integrity is
  as important as key secrecy. The counter belongs to the device and keys move between devices,
  so a key's counter history must move with it (section 4.1).
- **The gateway's node registry** (who is allowed to talk) and **downlink queue** (remote shell
  lines queued for sleeping nodes).
- **Control of the gateway** through MQTT: add, remove or re-key nodes, open pairing windows,
  read keys (`node_key_reveal`), queue remote shell lines.
- **Firmware integrity**: what runs on the boards.

## 3. Attackers considered

1. **Passive RF listener** in range, recording everything, including pairing exchanges.
2. **Active RF attacker**: injects, replays, delays and jams frames; can be present during a
   pairing window and run a man-in-the-middle.
3. **Network attacker** on the gateway host's LAN (reaches the MQTT port if it is exposed).
4. **Local unprivileged process or user** on the gateway host.
5. **Physical attacker** holding a node or gateway (USB, SWD, the ROM bootloader).
6. **Supply-chain attacker**: a compromised dependency, GitHub Action or release artifact.

Out of scope: RF jamming as a denial of service (inherent to radio), side channels on the
STM32L0 AES engine, attacks requiring decapping the chip.

## 4. Mechanisms

### 4.1 Radio frames (`firmware/src/radio`, `crates/net`, `crates/radio`)

- **AES-128-CCM** on the STM32L0 hardware AES engine (N = 13, L = 2, 8-byte tag). The whole
  cleartext header (`format/type | flags | src | dest | counter | [bulk_idx]`) is the AAD, the
  payload is encrypted. Verified against FIPS-197 and RFC 3610 vectors on hardware
  (`crypto_aes_kat`, `crypto_ccm_kat`, `crypto_frame_loopback`).
- **Nonce uniqueness**: one allocator (`TxCounter::alloc`, used by every TX path: data, ACK, beacon,
  bulk, pairing, keyed join) hands out a counter that is already consumed before the caller seals or
  awaits anything, so a cancelled transfer can never leave a counter for reuse. The counter persists
  through a reserve-ahead watermark (RESERVE = 1024): boot resumes at the last durable watermark. Any
  network record without a readable watermark (a lost watermark), stored keys without one (a node's
  provisioning record or a gateway's non-empty registry, whichever firmware runs: a reflashed board
  keeps both; keys are written once and early in the EEPROM log, the watermark often and late, so a
  corrupt record can orphan every network record and leave only the keys), a failed or unverifiable
  watermark write, and a watermark at the `u32` ceiling all start TX **locked** (fail closed: receive
  still works, transmit refuses).
- **Keys move, counters do not.** A key exported from a gateway (`NodeKeyReveal`) carries two
  floors: the gateway's durable watermark (above every counter it sent under any key; `u32::MAX`
  when its history is unknown) and the node's last-seen. A gateway importing the key
  (`NodeAdd`) first raises its own counter to the TX floor, durably (written and read back,
  refused otherwise), then stores the key and starts the node's lane at the other floor; an
  unknown history (`u32::MAX`) is refused. Without it, a gateway at the same address whose
  counter restarted (a wiped store, a replacement dongle pinned to the old address) re-imported
  its registry and repeated every `(key, gw_addr, counter)` nonce of its earlier life, invisibly
  (a node does not lane-check an ACK's own counter). A node key never moves to another node's
  counter: only that node knows its history and keys never leave a node, so every `Provision`
  carries a freshly minted key (the CLI mints one per cable pairing).
- **No default-key fallback.** With registered peers only (both products), `send` refuses an
  unregistered destination before taking a counter: nothing is sealed under the default key. (The
  push-button used its link key as the default key: with its own address set to the gateway's,
  `add_peer(gateway)` was refused and every uplink went out under the link key with the
  gateway's `src`, colliding with the gateway's nonces. Its default key is now all-zero and
  unused, and a refused gateway keeps the radio off.)
- **Replay protection**: a per-peer replay lane (highest accepted counter) persisted in EEPROM,
  each lane record carrying a 4-byte key-check value (first 4 bytes of AES_K(0^128); CCM never
  encrypts an all-zero block, so it leaks nothing usable). A lane is restored only under the same
  key, so a re-keyed node starts a fresh window instead of being dropped as a replay. Counter 0 is
  always a replay. Re-ACKs of a retransmitted frame are capped per counter.
- **Replay across a reboot.** A lane record lags the live lane by up to its persist period, and that
  many recorded frames replay into a rebooted receiver. The period is per device: a node persists its
  gateway's lane on **every** accepted frame (it hears a few downlinks per boot; with the lazy period of
  32 its lane was never written, and a recorded `system reboot` downlink could be replayed after every
  reboot of the node, repeatedly, since the remote-shell dedup is RAM-only). A taf **listening** node
  (always receiving, `radio_actuator`) persists on every accepted frame too, although it may hear many
  downlinks: with a lagging lane a recorded `system reboot` would replay into it after every reboot, a
  reboot loop on a node that switches mains. One small KV record per command is negligible wear at
  command rates (docs/firmware/storage.md: one write per second exhausts the store in about a year). The
  gateway keeps 32 (wear), so after a gateway reboot up to 31 recorded uplinks per node are accepted
  again; the host bridge drops every uplink whose counter is not above the highest it published for that
  node (counters only grow; a re-key resets it), so they never reach MQTT as new events.
- **Registered peers only**: the gateway and the push-button drop any sender that is not in the
  peer table on its cleartext header, before CCM work, before any ACK and before any EEPROM write.
  (A shared default-lane key existed and was computable from public data; it is disabled in the
  products.)
- **Gateway forwarding**: the host bridge publishes uplinks only for registered nodes.

### 4.2 Getting a key onto a node

Three paths; each refuses a reserved address (0, broadcast) or the gateway's own. OTA pairing
also refuses an address that is already registered (the key agreement is unauthenticated, so a
re-pair needs a `NodeRemove` first); a cable `NodeAdd` **overwrites** a
registered address by design (an authenticated host action: the re-provision path).

1. **Cable provisioning** (`tower nodes add --cable`): the host generates the key with the OS
   CSPRNG and writes it to the node over the node's USB cable (a typed `Provision` frame, never a
   shell line). The gateway gets the same key through the MQTT `node_add` RPC, as clear JSON on
   `gateway/cmd`, and the bridge writes it to the dongle over its own USB link. Nothing crosses
   the air, but the key does cross the MQTT link, in plain text when that link leaves loopback
   without TLS (`--broker-allow-plaintext`, or a plain external broker): run the command on the
   gateway host or over TLS (section 4.4, residual risk 5, and "Key material and counter floors"
   in [`mqtt-api.md`](cli/mqtt-api.md)). The key is fresh for every provision (a node's counter
   restarts with its store).
2. **OTA pairing v4** (`tower nodes add`, an operator-opened window): an X25519 key
   agreement, both ends proving the derived key:

   | Frame | Content |
   |---|---|
   | JOIN_REQ (node) | node ephemeral public key |
   | JOIN_RESP (gateway) | gateway ephemeral public key, gateway confirm tag |
   | JOIN_CONFIRM (node, under the new link key) | node confirm tag |

   One SHA-256 hash of the whole transcript (both addresses, both public keys) feeds HKDF for the
   link key and both confirm tags. Nothing in it says who the other end is (residual risk 1): up
   to v3 a 6-digit code and a commitment round let a person compare the two ends, which nobody
   can do on a node without a display (dropped, [decision D36](decisions.md)). Ephemeral secrets come from the
   hardware TRNG only (pairing is refused if the TRNG is unavailable) and are zeroized after use.
   A node keeps one ephemeral across its unanswered JOIN_REQs (only the public key is on air) and
   draws a new one after any answer, so no key pair of the gateway answers
   twice, and the node's changes with the first answer it gets. The registry entry is
   committed only after a valid node confirm, and only for a
   handshake that ends inside the operator's window (a JOIN_REQ too close to its end is not
   answered). The node commits only on the gateway's acknowledgement of a confirmed uplink under
   the new key, which only a holder of the key can seal; without one it discards the key, so a
   lost confirm leaves neither end half-paired. Until then the new key is on trial: nothing of it is
   in the EEPROM, and a pairing that fails, or that a reset cuts off, leaves the node's present
   key with its replay lane as it was (`Net::try_peer_key`). Cost on the Core Module: one X25519 scalar
   multiplication per side during the exchange: 202 ms at the firmware's clock, in hand-written
   assembly by Thomas Pornin (`crates/net/src/x25519.rs`), whose instructions are the original's. It
   takes the same 3,230,808 cycles for every secret and point (`crypto_x25519_kat`, on the board,
   with the RFC 7748 vectors); `just x25519` holds it and the field arithmetic in it against an
   independent reference in an emulator, on inputs that reach the rare carries, on every push.
3. **Keyed join** (E4): a node that already holds its per-node key (cable or factory
   provisioned, or a replacement gateway that imported the node keys with their counter floors,
   section 4.1) finds its gateway with two frames sealed under that key; both ends prove the key,
   nothing secret travels, and a recorded request is a replay. The responder is opt-in per device
   and switchable on the gateway (`keyed-join` setting). Duty-cycle mode only. Today only the
   example `firmware/examples/net_keyed_join.rs` initiates one (`Net::join_keyed`): the product
   push button does not, and the product gateway only answers keyed joins.

**Renewing a key** (`tower nodes renew-key`, [decision D37](decisions.md)): the two ends of a pairing agree on a new
link key over the air, with the pairing's X25519 key agreement run in confirmed frames under the
present key, which also goes into the derivation ([radio.md](firmware/radio.md), *Key renewal*). Only
a holder of the present key can start, answer or sit in the middle of one. The gateway saves the new
key next to the old one before the node may use it, and drops the old one when a frame opens under the
new one, so a power cut at any point leaves two ends that understand each other. Both then erase the
old key from the EEPROM, not only its place in the store: a board read out later does not open what
was recorded before. Counters and replay lanes go on across the change. The present key is never told
in the middle of one (`NodeKeyReveal` answers `Busy`).

### 4.3 USB console (`crates/protocol`, `firmware/src/console.rs`, `cli/`)

- No cryptography: physical access to the cable is the trust boundary.
- Decoding is hardened against hostile bytes from either end: COBS framing with bounded buffers,
  CRC-32 checked before anything else, exact-length postcard decoding (trailing bytes rejected),
  fuzzed (`fuzz/protocol_frames`, `fuzz/protocol_radio`).
- Every frame carries a 16-bit schema tag folded from a structural hash of the message schema;
  a peer built from another source tree is rejected on its first frame (this is mismatch
  detection, not a security control).
- Destructive device commands (`system eeprom wipe`, address changes) are refused over the radio
  remote shell (`Denied`); they run only from the USB console. `system reboot` is allowed
  remotely.
- The host CLI escapes control characters from device and MQTT text on every plain output path
  (no terminal escape injection); the TUI is immune by construction.

### 4.4 Gateway host and MQTT (`crates/mqtt`, `cli/src/gateway`, `cli/src/client`)

- The embedded broker is **anonymous on a loopback bind** (the default, 127.0.0.1:1883), with or
  without TLS: a decision, loopback is the trust boundary (see residual risk 5). **Any other bind
  requires a login** (`--mqtt-user` + `TOWER_MQTT_PASSWORD`) **and TLS**
  (`--broker-tls-identity`, a PKCS#12 server identity, password in `TOWER_BROKER_TLS_PASSWORD`);
  `--broker-allow-plaintext` waives TLS explicitly and prints a clear-text warning. A configured
  login is enforced on any bind. The policy is one pure function (`tower_mqtt::broker::access`) with a
  unit-tested matrix.
- TLS is the platform's stack through native-tls (Security.framework, SChannel, OpenSSL linked
  statically on Linux); rustls is not used (the version rumqttc builds against carries
  RustSec advisories). Minimum TLS 1.2.
- The embedded broker is rmqtt, on a plain listener on 127.0.0.1 (a free port) that asks every client for
  the login. Its public port, TLS or plain, is a front end of our own (`broker::front`): its accept loop
  never waits on a peer, each connection gets its own task and is closed when the broker has not accepted
  its login 10 s after it connected, at most 32 handshakes are in flight and 64 connections open, and a
  connection past either limit is closed at once. On a TLS port no byte reaches the broker before a
  finished handshake. rmqtt then sees every client as 127.0.0.1, which changes no decision (no rule of
  the broker or of the access policy looks at the peer address; the limits sit in the front end, in
  front of the hop). The server identity is loaded once at startup (a new certificate takes a
  restart), so a connection costs no PKCS#12 decryption. What one client can take of the memory is bounded:
  packets of 64 KB, 2000 waiting messages per session, 128 sessions, 10,000 retained messages.
- Clients (`tower gateway --mqtt`, `tower gateway status`, `tower nodes`): `mqtts://` or `--mqtt-tls`; the OS
  roots plus optional `--mqtt-ca` roots; the certificate must name the host dialled (always
  checked, no switch to disable it); optional client identity for mutual TLS
  (`--mqtt-client-identity`, password `TOWER_MQTT_CLIENT_IDENTITY_PASSWORD`). A login sent over
  plain MQTT to a non-loopback host gets a warning, not a refusal. PKCS#12 passwords are
  never printed; `tower` takes them only from the environment, TOWER Playground keeps them in its
  `settings.json`, which only its user can read. Every TLS file is validated at startup.
- The gateway's own client connects to the listener behind the front end, with the same login: an
  in-process TLS hop authenticates nothing, and this keeps the bridge's (re)connects clear of whatever the
  network sends the public port (residual risk 5).
- A retained command runs at most once (its live delivery); the stored copy a broker replays is
  ignored and cleared. Payload sizes and request ids are bounded;
  duplicate requests (QoS 1 redelivery) are dropped; node names are printable and unique; keys
  are redacted in the TUI's MQTT mirror.
- **What a node says about itself is checked** (`tower_protocol::table::check`, fuzzed): a property table
  comes from the node and becomes MQTT topics, JSON and a file name, so the bridge takes it only whole, with
  the fingerprint it asked for, and when it passes: names of lowercase letters, digits and `-` (no topic
  level, wildcard or path can be made of them), none twice, units without control characters, ranges in
  order, 64 properties and 2,048 bytes at most. The fingerprint is a CRC-32: it names a table and finds a
  damaged one, it does not prove who wrote it. Only a paired node is asked, a piece nobody asked for is not
  taken, and one node teaches 64 tables at most while the bridge runs. One that lies can give its own values
  false names, and, if it is the first with a fingerprint made to match, those of the other nodes with that
  app too (never the standard apps': their tables are built in, and no node is asked for them). The files in
  the data folder (`tables/`) pass the same check when they are read.

### 4.4.1 The app's local API: MCP (`crates/hub/src/api`, `crates/hub/src/mcp`)

TOWER Playground can serve MCP (docs/mcp.md) on `POST /mcp`. Its tools can do what the app's
pages do, writes included: pair, set properties, remove nodes, reboot the dongle, flash boards,
run node shell lines, publish on the broker.

- **Off by default** (`settings.api.enabled`), and the tools that change anything are not listed
  or callable until `settings.api.allow_control` is on as well. A hidden tool answers like an
  unknown name. `update_settings` changes only an allowlist of the app's settings (theme,
  language, the gateway's mode and port, the prefix, retention, the MQTT log, notifications,
  updates): never the API's (`api.*`), the embedded broker's (its address, login and
  TLS) or the remote broker's (its host and port too: the app logs in to whatever host they
  name, so a client that could change them could send itself the stored login), so a client
  cannot widen its own access. `get_settings` hides the token and the passwords, all outside the
  allowlist. It saves over the settings it read and is refused when they changed meanwhile, so
  it cannot put back a change of the user's (the API's switches included).
- **The token on every request:** `Authorization: Bearer` with the token (48 hex characters from
  the OS random source, compared in constant time), on loopback too. Any local process of any
  user can reach a loopback port, and the read tools alone show the network, its MQTT traffic and
  the gateway's log, so no request is let in for where it comes from. (The embedded broker's
  loopback listener stays anonymous by design, 4.4: a local process can still drive the gateway
  over MQTT. What the token keeps from it is what MQTT does not carry: flashing and resetting
  boards, the app's settings, its logs.)
- **Loopback only:** it binds 127.0.0.1, and a request's `Host` must be a loopback name. Its
  `Origin`, if any, must be an http(s) page on a loopback name. Both are checked on every request
  and before the token: a web page of another site reaches a loopback port through
  the user's browser (a request across origins, or DNS rebinding: a name that resolves to
  127.0.0.1), and a leaked token must not be enough for it, nor the server a way to try tokens.
- **No network listener:** the server speaks plain HTTP, where the token and every answer
  could be read and changed on the way (an answer an AI assistant then acts on), so it has no
  switch to listen on the network until it has HTTPS (T46). A client on another computer
  tunnels the port over SSH (residual risk 13).
- The token lives in `settings.json` in plain text (mode 0600 on Unix, the user profile's
  permissions on Windows; like the broker's passwords), and each client keeps a copy in its own
  configuration. A process of the same user can read it, and could as well open the dongle's
  port or edit the settings: the token is no defence against it. A copy of the file given away
  gives the token away. It is generated at the first start and saved, and is read at every request: a new one
  made on the Connect page applies at once, one written into the file by hand at the next start. The app's own
  window gets it only when the user copies it, never with the settings.
- The history (`history.db` beside the settings: values, events, when somebody moved or pressed a button) is
  kept in plain text too, for its user alone to read (mode 0600 on Unix). It leaves the computer only by an
  export, or by the tools of this server.
- The tools reach the service only through its handle, the calls the app's pages make, so they
  pass the same checks: a set against the property table, a board's port claimed by one action
  at a time, the gateway's own refusals.
- Bodies are limited to 256 KiB and batches to 32 calls. A tool call runs off the server's
  runtime (`spawn_blocking`), so a long one (a flash, a pairing window) holds no connection's
  task, and the server stops with the app within 500 ms however long a call runs. There is no
  per-client connection limit yet (tower-bridge has one), nor a bound on the calls running at
  once or on a request's time (a batch runs its calls in turn, each up to its own wait, a shell
  line's 300 s): only a client with the token on this computer can use that.

### 4.4.2 Node-RED in the app: Flows (`crates/hub/src/flows.rs`, `gui/node-red`)

TOWER Playground runs Node-RED as a program of its own once the user turns Flows on. Its editor can run any
program on the computer (the `exec` block, `function` blocks, blocks from the internet), so whoever reaches the
editor has the user's account. What keeps others out:

- **Off by default** (`settings.flows.enabled`), and no MCP tool can turn it on.
- **Loopback only**: it binds 127.0.0.1, with no switch to change that.
- **A token on the editor and its whole admin API**, on loopback too: 48 hex characters from the OS random source, new
  at every start of the app, never stored. The app hands it to Node-RED through its standard input (not as an
  argument or in the environment, which other programs can read), and to its own window in the address of the frame.
  There is no name and password to guess. The browser gets in with a code that works once and for 60 seconds
  (`/open/<code>`), so the address the app gives to the system, which other programs can see, opens nothing later.
  The editor then keeps the token in the browser's storage for that address, until the app is closed.
- **A guard in front of everything** (`guard.ts`): an HTTP server of ours listens, and Node-RED is attached behind
  it, so that no handler of Node-RED or of an added block can be reached around it. It refuses a `Host` that is not
  a loopback name with our port (DNS rebinding), an `Origin` other than our own (a web page of another site, which
  reaches loopback ports through the user's browser, WebSockets included) and a request the browser marks as
  coming from another site, except for opening the pages themselves. Only the app's window may show those in a frame
  (`frame-ancestors`).
- **The dashboard and the addresses of `http in` blocks ask for no token.** They are what the flows offer to others: any
  program and any user of this computer can open them, as the loopback broker (residual risk 5). Web pages cannot,
  by the guard. What a flow does when it is asked is its author's choice.
- **The login of the broker** reaches the flows as variables of their process; the flows hold only the names. A flow can
  read them, as it can read every file of the user. The password of a client certificate for a remote broker is not
  handed over: with such a broker the user sets the block up by hand.
- **In the app's window** the editor is a frame of another origin, with a `sandbox` that keeps it from leading the window
  elsewhere; the window's own commands (Tauri's IPC) are for the app's pages only. A new window opens in the
  system's browser, http(s) addresses only. Frames may load loopback addresses and `data:` ones, which is how the
  editor saves a file it exports; such a page has an origin of its own and can do less than the editor. On Linux,
  WebKitGTK does not tell Tauri which frame a message came from: there the capabilities (the app's own origin) are
  what keeps the frame from the commands, and a block that puts a script into the editor must be counted as having
  them.
- **What it is made of**: a lockfile of its own, installed without running any package's scripts; the official Node.js,
  checked against a checksum in the repository. CI checks the packages for known vulnerabilities
  (`gui/scripts/flows-audit.ts`); fixed versions Node-RED does not name yet are taken through `overrides`. The
  exceptions are named there with the reason.

### 4.5 Storage (`crates/kv`, `firmware/src/storage.rs`)

- Append-only key-value log in two EEPROM halves with a compaction flip; every record is
  CRC-protected; a torn write at the tail is ignored; the word holding the tag after a new record
  is cleared before appending, so stale bytes can never be read back as records (a fuzz finding:
  without it, an old TX watermark could resurface after corruption, a nonce-reuse path).
- Power loss is modelled at the EEPROM's real granularity: the STM32L0 data EEPROM programs and
  keeps ECC per aligned 32-bit word, and a byte program (the HAL's for an unaligned head or tail)
  erases and reprograms the whole word, so a cut can lose the whole word, bytes before the
  written offset included. Records are therefore padded to whole words and every write is whole
  words at a word-aligned offset, so a torn word never holds a committed byte; an append clears
  an unreadable log end first and writes its header word last, so a cut anywhere leaves the state
  before it. (A review finding: with unpadded records, a cut in the next append's first byte
  programs failed the previous record's CRC, so the TX watermark read an older value, a
  nonce-reuse path, or a key vanished. The layout change formats an older store empty.)
- Factory reset (`system eeprom wipe confirm`) is a power-loss-safe flip to an empty store,
  freezes the store until reboot and keeps the wear counter.
- Host tests cut the power inside every word program of every store path (append, delete, the
  in-line and incremental flips, maintenance, wipe, format), with the torn word left as it was,
  erased or garbled, and require every key to read its value from before or after the
  interrupted operation; the fuzz target (`fuzz/kv_store`) tears whole words the same way at
  random points against an independent model. A torn word that forges a valid CRC-32 is out of
  scope (a 2^-32 event).

### 4.6 Physical access (`crates/flasher`, `tower protect`)

- Without readout protection, the ROM bootloader and SWD can read flash and the data EEPROM,
  i.e. every key on the board.
- `tower protect` sets **RDP level 1** (an explicit, confirmed, opt-in production step): flash and
  EEPROM can no longer be read over the bootloader or a debugger. `tower unprotect` regresses to
  level 0, which mass-erases flash and EEPROM (keys and pairing are gone; the node must be
  re-flashed and re-paired). RDP level 2 (permanent) is unreachable from the tooling: the
  bootloader client refuses writes outside main flash, so option bytes cannot be written.
- The USB DFU path (`crates/flasher/src/dfu.rs`, the Core Module r1.x) changes none of this: it
  selects only the main-flash memory of the DFU bootloader (never the option bytes or the data
  EEPROM), builds no Read Unprotect and no mass erase, and refuses a protected chip. A board in
  its DFU bootloader (BOOT held at reset, or the r1 firmware's console reset) is as exposed as one
  in its UART bootloader: physical access to an unprotected board reads every key either way.
- The r1 firmware's USB console reboots into the ROM bootloader when its CDC control lines play
  the reset-into-bootloader sequence (as the r2 bridge's lines do in hardware), erasing the first
  page of each flash bank on the way (the L07x/L08x bootloader returns to valid code otherwise):
  any program that may open the console may reflash the board, or leave it without a bootable
  application, as on r2 it may reflash or erase it.
- The MCU's 96-bit unique ID is shown for inventory only; it is public and authenticates nothing.

### 4.7 Supply chain and CI (`.github/`)

- One pinned Rust toolchain (1.101.0), committed lockfiles, `--locked` everywhere, `cargo audit`
  on every lockfile and `npm audit` on both npm trees in CI, no dependency younger than 7 days, which cargo and npm
  refuse themselves (`.cargo/config.toml`, `gui/.npmrc`, `gui/node-red/.npmrc`) unless told that it is the only fix of
  a hole. The updates are by hand since Dependabot's version updates ended (2026-12-12; TASKS.md D28).
- Every GitHub Action pinned to a full commit SHA; workflows default to a read-only token;
  write permission only in the release publish job.
- Releases (`v*` tags, `release.yml`) build the `tower` archives, TOWER Playground and the
  firmware zip with `--locked`, publish SHA-256 checksums and signed build-provenance attestations
  (`gh attestation verify <file> --repo hardwario/tower`), and gate on: tag equals the workspace
  and the app's versions, the commit is on `main`, CI passed for that commit. The macOS app, dmg
  and `tower` are signed with a Developer ID and notarized, the Windows exes and the installer Authenticode-signed
  (Azure Artifact Signing), in jobs of their own in the `signing` environment (release tags only,
  a required reviewer), so no build script runs next to a signing credential; branch dry runs
  stay unsigned.
- TOWER Playground asks GitHub's API at its start and once a day which release is the newest (a switch in its
  Settings turns it off). The question says nothing about the user or the network, and the answer is only a link:
  the app neither downloads nor installs anything by itself.
- Repository rulesets: no force-push or deletion on `main`; all tags are immutable. Secret
  scanning with push protection, private vulnerability reporting, Dependabot security updates,
  immutable releases and CodeQL (Actions, Python) are enabled.

## 5. Residual risks and known limitations

1. **OTA pairing does not detect an active attacker.** A passive listener learns nothing, and a
   recording does not help later. Somebody transmitting in range while a window is open can answer
   the node in the gateway's place, join the network as a node of its own, or run a handshake with
   each side and sit between them; no end notices. The window is what limits it: an operator opens
   it, for a minute by default, and it closes on the first join. It closes with the bridge that opened
   it, too; one whose bridge was killed closes when the next bridge starts. A node that joined without being
   asked for shows in the registry and in the logs, unless it took the address of the node that was
   waiting (it is in the clear in its request): then the only sign is that the real node's pairing
   fails. While a window is open, every request costs the gateway up to ~1.1 s of its time (the
   shared secret, the wait for the confirm, a new ephemeral), so somebody sending them can keep the
   window busy; a forged answer costs the node ~0.4 s, in which it misses the real one. Outside a
   window neither listens. Where that is not enough, use cable
   provisioning (`tower nodes add --cable`) or the keyed join: a random symmetric key from the PC,
   nothing to agree on air, and nothing in it for a quantum computer either (X25519 recordings
   are exposed to one). The pairing hold (5 s on the Core button, docs/firmware/taf.md) opens no
   extra door: it only starts a join, which a gateway answers only inside an operator-opened
   window and never for an address it still has registered. A paired node takes it only while its
   gateway does not answer, which someone jamming the radio can bring about, but the hold still
   needs a hand on the node, and the old pairing stays unless a new one commits. The power-up
   gesture of a paired node (a hold started within 3 s of boot) pairs the same way; its factory
   reset erases the node's own keys and settings, which needs the same hand on the node. Only
   that hand can make either, or the USB console: `button simulate` (up to 30 s) is console-only,
   refused over the radio, so a broker-level intruder can neither run them fleet-wide nor inject
   clicks.
2. **Forward secrecy only from one key renewal to the next.** Whoever obtains a link key (e.g. from
   a board without RDP) can decrypt what was recorded under it and speak for the node until the next
   renewal (section 4.2). A renewal closes what came before it, and shuts out a thief who only has a
   copy of the key. It does not shut out one who holds the present key and transmits: they can
   take part in the renewal in the node's place, and the node itself is then left without its gateway
   (it shows as a node that is no longer heard). A key just replaced counts as present until the node has
   proved the new one, which a jammer can put off ([radio.md](firmware/radio.md), *Key renewal*). The
   gateway renews each key after 30 days of its running time (`key-renewal`), and at once when an
   operator asks; a node that is never heard keeps its key.
3. **Keys at rest are readable without RDP.** Development boards are open by default.
4. **No firmware authenticity.** Anyone with bootloader access can flash arbitrary firmware; RDP
   level 1 protects readout, not code integrity. There is no secure boot or signed update.
5. **Loopback MQTT is anonymous**, by decision, with or without TLS: every local process on the
   gateway host can control the network, read keys, queue remote shell lines and reboot the
   gateway (the `reboot` RPC). TLS is available
   for everything that crosses the network (required for a non-loopback embedded broker unless
   waived). Limits of the embedded broker's TLS (section 4.4): no client certificates
   (authentication is the login), and its slots are bounded, not reserved: a network peer that
   keeps 32 handshakes stalled or 64 connections open without a login (each renewed every 10 s)
   keeps new clients out
   while it does so (open sessions and the bridge itself continue). There is no per-address limit. Exposing the broker to an untrusted network
   calls for a firewall rule or an external, hardened broker (`--mqtt`).
6. **A stale older watermark is not detectable**: if EEPROM corruption hides the newest watermark
   record while an older one still precedes it, boot resumes below counters already sent
   (counter reuse). A torn write at the log tail (the normal power-loss case) is safe; closing
   this needs the store to report mid-log corruption so the network layer can fail closed.
7. **EU duty-cycle budget starts full on each boot**, so a forced reboot loop can exceed 1 %/h
   (bounded by the boot-loop backoff; to be checked against EN 300 220).
8. **US 915 hop beacons authenticate nothing.** The product apps hop on US 915 (FCC §15.247),
   and the beacons that carry the schedule are sealed under `gateway_network_key(gw_addr)`, which
   anyone can compute from the gateway's address (the node has no shared secret to use instead:
   its link key is per node). Forged beacons can lead a node onto a wrong schedule; it misses its
   gateway's beacons there, goes back to scanning and remembers nothing of the forged ones, so the
   attacker has to go on sending, as a jammer does (`tower_net::epoch`: what a node believes). Until
   2027-01-01 it kept the highest session number it had ever seen, and a single forged beacon with the
   highest there is shut it out until its next reboot. Data frames are
   unaffected (per-node CCM). OTA pairing on US 915 runs on one fixed carrier at reduced power
   (FCC §15.249, the EIRP still to be measured), so it reaches only a few meters: no wider
   window than on EU 868. US 915 single-channel operation at full power stays bench-only.
9. **Lane eviction**: after more distinct peers than the 16 lane slots have ever been registered,
   a removed peer's lane can be evicted; re-adding that peer under the same key restarts its
   replay window. Re-add under a fresh key. A paired node board that serves as a gateway keeps
   its pairing, but 16 nodes registered on it evict the lane of its own gateway: pair it again
   before it goes back to being a node.
10. **Counter floors are snapshots.** A key's export covers the counters its gateway had sent when
    it was read. Imported after that gateway kept transmitting (a key kept as a backup, restored
    onto a wiped gateway at the same address), the floor is too low and the counters sent in
    between are reused. Nothing can detect it: export at the moment the keys move and retire the
    old gateway, or re-pair the nodes. A node key re-provisioned onto a board whose counter
    restarted is the same break; only the cable path's fresh key per provision prevents it (the
    `Provision` op accepts any key a host sends).
11. **Replay windows left.** The host's per-node counter check is RAM-only: a host restarted
    together with the dongle publishes up to 31 recorded uplinks per node as new once (until the
    node's next genuine uplink). The gateway queue is at-least-once: if every ACK of a delivered
    downlink is lost, the gateway delivers it again under a fresh counter, and a node that
    rebooted in between (a `system reboot`) runs it again, bounded by the item's TTL. A failed
    lane write (EEPROM fault), on a node or on the gateway, leaves the stored lane behind the live
    one until the next accepted frame, which tries again.
12. **Listening nodes spend the gateway's airtime.** A downlink to a taf listening node
    (`radio_actuator`) goes out at once from the gateway, under the gateway's EU duty budget (1 %),
    so anyone allowed to publish `nodes/{addr}/set/...` or a remote shell line can drain that
    budget and delay every node's downlinks (and the gateway's ACKs) until it refills. The MQTT
    access policy (4.4) is the control; the queue's per-node cap (2 items) bounds what one burst
    holds. A listening node absent from the air is tried again after 2 s, the pause doubling per
    miss up to 64 s (`tower_gateway::listen`), until the item's TTL ends; meanwhile the other
    listening nodes' commands go ahead. On US 915 there is no duty budget to drain: such a
    downlink goes out in the current hop slot, one per slot at most and inside the slot's dwell,
    so the per-channel occupancy stays what the hop schedule bounds (FCC §15.247), and a slot
    that carries one listens for uplinks 125 ms instead of 250 ms (uplinks start right after the
    beacon). A publisher can still choose when its commands go out, and so which hop channel
    carries them (`docs/firmware/radio.md`, *A listening node on the schedule*).
13. **The app's API is plain HTTP on loopback.** The server listens on 127.0.0.1 only, so its
    traffic stays on this computer; the token that opens every tool `allow_control` allows is in
    plain text in `settings.json` and in each client's configuration, readable by the user's own
    processes (4.4.1). Reaching it from the network (a phone, another computer without an SSH
    tunnel) waits for HTTPS, as tower-bridge has, in the REST API's phase (T46).

14. **Flows run with the user's rights.** A flow somebody gives the user, or a block installed from the internet, can do what
    the user can; nothing in the app contains it. The dashboard and the `http in` addresses are open to every program
    and user of the computer (4.4.2). Two parsers in Node-RED's tree have known faults without a version that fits
    (`flows-audit.ts`): a hostile page a flow reads can keep Node-RED busy, until the app starts it again after
    20 seconds.

## 6. Questions for the reviewer

1. The nonce uniqueness argument (section 4.1): one allocator, consumed before any await,
   reserve-ahead watermark, fail-closed boot conditions, counter floors on a moved key. Is there
   a path that reuses `(key, src, counter, bulk_index)`?
2. Pairing v4 (section 4.2): is the key agreement in three frames (X25519, one SHA-256 hash of the
   transcript, HKDF for the key and both confirm tags) sound for what it claims, no protection
   from an active attacker in the window? Is the transcript binding complete? Does the refusal logic
   leave a window for registry takeover?
3. Key renewal (section 4.2, [radio.md](firmware/radio.md), *Key renewal*): two ends that agree on a new
   key while either may restart, with the gateway holding both keys until the node has proved the new
   one. Is there an order of lost frames and restarts that leaves them without a common key, or a way
   to keep the old one in use?
4. Keyed join: replay and reflection resistance across reboots of either side.
5. The key-check value in lane records (AES_K(0^128) truncated): any interaction with CCM that
   makes it a leak?
6. The storage log's power-loss and corruption behaviour (section 4.5) with respect to the
   counter watermark (residual risk 6).
7. The MQTT access policy for a gateway host shared with other services, and the plain loopback
   listeners behind a TLS embedded broker (the front end's upstream and the bridge's own client;
   section 4.4).

## 7. Where things live

| Topic | Code | Docs |
|---|---|---|
| CCM, frame format, nonce | `firmware/src/radio/{aes,ccm,frame}.rs` | `docs/firmware/radio.md` |
| Counters, replay, pairing, keyed join kernels | `crates/net` (host-tested) | `docs/firmware/radio.md` |
| Network layer runtime | `firmware/src/radio/net/` | `docs/firmware/radio.md` |
| Gateway registry and queue | `crates/gateway`, `firmware/apps/radio_gateway.rs` | `docs/firmware/gateway.md` |
| Console framing and schema tags | `crates/protocol` | `docs/protocol.md` |
| Storage | `crates/kv`, `firmware/src/storage.rs` | `docs/firmware/storage.md` |
| Readout protection | `crates/flasher/src/rdp.rs`, `cli/` | `docs/flasher.md`, `docs/cli/cli.md` |
| The app's local API (MCP) | `crates/hub/src/api`, `crates/hub/src/mcp` | `docs/mcp.md` |
| MQTT gateway | `crates/mqtt` (the bridge, the broker, TLS, the RPC client), `cli/src/gateway`, `cli/src/client` (their flags and front ends) | `docs/cli/cli.md` |
| Fuzzing | `fuzz/` | `docs/fuzzing.md` |
| An attacker in range, on real boards | `firmware/bench/net_rogue.rs`, `hil/tests/rogue.rs` | `docs/test-strategy.md`, layer 5 |
