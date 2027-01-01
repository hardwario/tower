# TOWER Gateway: the wireless product guide

> **Status:** shipped and HW-verified. The two product
> apps, `apps/radio_button.rs` (a sleeping sensor node) and
> `apps/radio_gateway.rs` (the network coordinator), are complete firmwares, not
> skeletons. The host side (`tower gateway`, `tower nodes`, `tower net`, MQTT) lives in the
> `tower` CLI (`cli/`); this guide is the **device** side and the wire contract between them.

This is the standalone reference for the TOWER gateway product: a wireless push-button node
that reports button/temperature/accelerometer events and sleeps between them, a Radio Dongle
that bridges the secured radio network to the host, and the schema they speak. For
the radio stack itself (framing, CCM, pairing handshake, FHSS, duty cycle) see
[`radio.md`](radio.md); for the console framing and the settings framework see
[`console.md`](console.md).

---

## Three pieces

```
   push-button node  ──radio (CCM, NodeMsg schema)──▶  gateway dongle  ──serial──▶  tower gateway  ──▶ MQTT
   apps/radio_button        transparent bridge       apps/radio_gateway              (cli/)          tower nodes / net
   (STM32L083, sleeps)           forwards Uplink verbatim  registry + queue + pairing      TUI | --service
```

1. **Node** (`radio_button`): a battery product. Button events (with per-kind counts),
   periodic temperature, accelerometer tilt events. STOPs between events (µA); the SPIRIT1
   sleeps. Downlinks reach it through the gateway's queue on its next uplink.
2. **Gateway** (`radio_gateway`): the USB Radio Dongle. A **transparent bridge**: it
   authenticates/decrypts each uplink at the net layer and forwards the application payload
   *verbatim* to the host; it never decodes the node's app schema. What it owns is
   *coordination*: the node registry, the downlink queue, pairing, and radio diagnostics.
3. **Host** (`tower gateway`): decodes the radio application schema, bridges to MQTT, and
   drives the gateway via the management channel. See the [CLI manual](../cli/cli.md)
   (Gateway & MQTT) and, for the MQTT topics and payloads, the
   [MQTT API reference](../cli/mqtt-api.md).

The transparent-bridge split is the design's backbone: **a new node app type needs no gateway
firmware change**, because the gateway never interprets `NodeMsg`/`NodeCmd`; only the node
firmware and the host CLI agree on that schema (tagged separately; see below).

---

## The gateway link

Four console message types carry the gateway link, on top of the log/event/shell set (full table
in [`console.md`](console.md)):

| Type | # | Dir | Payload |
|---|---|---|---|
| `MgmtResponse` | 7 | T→H | `req_id, result, chunk, last, data` (chunked reply, `ShellResponse`-style) |
| `Uplink` | 8 | T→H | `src, counter, rssi, lqi, data` (a node's radio payload, forwarded verbatim) |
| `RadioStat` | 9 | T→H | ambient channel-RSSI sample, or a per-TX delivery outcome |
| `MgmtRequest` | 18 | H→T | `req_id, op` (a `mgmt::MgmtOp`) |

Two **separately tagged** schemas ride these frames:

- **`tower_protocol::mgmt`**: the console-side management contract (host ↔ device), part of the
  console schema: covered by `CONSOLE_TAG` in every frame header. `MgmtRequest{req_id, op}` → one
  or more `MgmtResponse` chunks with the same `req_id`; the `data` chunks concatenate into a
  stream of postcard records typed per op.
- **`tower_protocol::radio`**: the application schema *inside* the encrypted radio frame, carried
  opaquely by `Uplink`/`QueuePush`. Tagged by its own `RADIO_TAG` (2 bytes, LE) at the head of
  every envelope, so a radio-only change leaves the console tag alone and the gateway never
  decodes it; the node and the host check it on every envelope (a node or host built from
  another checkout: `SchemaMismatch`, logged with both tags). Envelope:
  `RADIO_TAG ‖ postcard(NodeMsg | NodeCmd)`, always ≤ `MAX_RADIO_PAYLOAD` (74 B).

### Management ops (`mgmt::MgmtOp`)

| op | served by | reply record |
|---|---|---|
| `Describe` | both | `DeviceInfo` (role probe: the authoritative "is this a gateway?"; also the firmware name + version, for a host that missed the boot `Hello`) |
| `NodeList` | gateway | `NodeEntry` × N (chunked) |
| `NodeAdd {addr,key,name,flags,tx_floor,rx_floor}` | gateway | none (install a cable-paired node, or a moved key with its counter floors) |
| `NodeRemove {addr}` / `NodeUpdate {addr,name?,flags?,table?}` | gateway | none |
| `NodeRevealKey {addr}` | gateway | `NodeKey` (the only path that discloses a stored key; with its counter floors); `MGMT_BUSY` while the key is being replaced |
| `NodeRenewKey {addr}` | gateway | none: the node is on the list (*Key renewals*, below); the end is a `RadioStat::KeyRenewed`, and until then `NodeEntry.renewing` is set |
| `PairingOpen {window}` / `PairingCancel` | gateway | `Paired {addr}` (delayed) / `MGMT_TIMEOUT` |
| `QueuePush {node_addr,ttl,data}` | gateway | `QueueId` |
| `QueueList {node_addr}` / `QueueDrop {node_addr,item?}` | gateway | `QueueEntry` × N / none |
| `StatsConfig {channel_period_ms}` | gateway | none (RAM override of `stats-period`) |
| `Provision {addr?,gw_addr,key,band,channel}` | node | `ProvisionAck` |
| `JoinOpen {window}` | node | `Joined {gw_addr}` (delayed, after the commit round) |

Result codes: `MGMT_OK`(0), `UNSUPPORTED`(1), `BAD_ARG`(2), `NOT_FOUND`(3), `FULL`(4),
`BUSY`(5), `STORAGE`(6), `TIMEOUT`(7). An op a device does not serve → `UNSUPPORTED`; a
concurrent pairing window → `BUSY`. **Keys:** a cable-provisioned key is minted by the host
(its CSPRNG) and travels host→device in `NodeAdd`/`Provision`; an OTA-paired link key is
**derived on both ends** by the X25519 key agreement (docs/firmware/radio.md "OTA pairing") from TRNG
ephemerals, so `PairingOpen` carries no key. Keys never travel device→host except through the
deliberate `NodeRevealKey`.

### Radio application schema (`radio::NodeMsg` / `NodeCmd`)

The application messages are generic: an app declares **properties** (its property table;
`docs/firmware/taf.md`) and the framework carries their values. The messages do not depend on any app's
table, so a host and a node built with different ones understand each other.

Node → host (`NodeMsg`): `Info(NodeInfo{firmware_name, firmware_version, session_id, sleeping,
wants_time, table})` · `Report{table, values: Vec<(id, value)>}` (up to `MAX_REPORT` property
values) · `Event{table, id, value, count}` · `Shell(NodeShellChunk{cmd_id, result, chunk, last, text})` · `Table{from, last, data}` (a
piece of the node's property table, ≤ `RADIO_TABLE_CHUNK` = 67 B). Every value is an
`i32` that the property's type interprets. An event's `count` is RAM-only; a reset means the
node rebooted (watch `NodeInfo::session_id`).

`table` in a `Report`, an `Event` and a `Set` is the mark of the property table the ids are of (16 bits
folded from its fingerprint): a host never reads a value by another app's table, and a node ignores a set
made for one (it answers as to `Describe`), whichever end has not heard yet that the board was flashed.

Host → node (`NodeCmd`): `Set{table, id, value}` (a control or a setting), `Time{unix, utc_offset_min}`
(the wall clock, answering `wants_time`), `Describe` (send an `Info` and a full report: for a
host that does not know the node's table yet, neither from its registry entry nor from an `Info`),
`Table{from}` (send the property table from that byte on, for a host that does not have the table the
node's `Info` names; `docs/firmware/taf.md`, *A node describes itself*) and `Shell{epoch,
cmd_id, line}`, each queued as a downlink. The node runs a `Shell` line in
the standard shell dispatcher and answers with `NodeMsg::Shell` chunks (≤ `RADIO_SHELL_CHUNK` =
56 B) correlated by `cmd_id`. `epoch` is a random per-host-process tag: the queue is at-least-once,
so the node de-duplicates re-deliveries on `(epoch, cmd_id)`: the random epoch stops a restarted
host that reuses a low `cmd_id` from being mistaken for a re-delivery (the "empty checkmark" reply).
A re-delivery is not run again: when the first run's reply all went up, the node answers with an
empty `last` chunk and the cached result; when it did not (a chunk went undelivered and the rest
was dropped), it numbers that answer past the lost chunk, so the host reports the reply truncated,
with the text `(reply lost on the air: ran once, not run again)`, never an empty success.

### TX outcomes (`RadioStat::Tx.outcome`)

`TX_DELIVERED`(0, node ACKed), `TX_NOT_DELIVERED`(1), `TX_BUSY`(2), `TX_DUTY_LIMITED`(3),
`TX_ERROR`(4), `TX_EXPIRED`(5, TTL lapsed with no acknowledged delivery: never transmitted, or transmitted with no ACK, so the node may have run it).

---

## The push-button node (`radio_button`)

A sleeping taf node (`docs/firmware/taf.md`, kind `button`). Every enabled button gesture is a `button`
event with its running count. Like every taf node, it also measures the temperature every
`report-period` (sent on a change of `report-delta`, or at the latest with the heartbeat) and
raises `tilt` events from the accelerometer's tilt interrupt. Every setting is remote-settable (MQTT `set/<name>`, or
`system settings set ...` over the remote shell).

### Settings

| setting | kind | default | range / values | effect |
|---|---|---|---|---|
| `report-period` | uint s | `60` | 5..86400 | temperature measure cadence |
| `report-delta` | fixed °C | `0.50` | 0..10.00 | send when |ΔT| ≥ this; `0` = every period |
| `led` | bool | `on` | on/off | event feedback on the LED |
| `accel` | enum | `medium` | off/low/medium/high | tilt threshold (applied at once; `off` powers the accelerometer down) |
| `heartbeat` | uint s | `900` | 60..86400 | max interval between uplinks (`NodeInfo`) |
| `press` | bool | `off` | on/off | master enable: Press events |
| `release` | bool | `off` | on/off | master enable: Release events |
| `click` | bool | `on` | on/off | master enable: Click events |
| `hold` | bool | `on` | on/off | master enable: Hold events |
| `click-timeout` | uint ms | `500` | 50..5000 | max press length still counted a click (**boot-applied**) |
| `hold-time` | uint ms | `1000` | 100..10000 | press length that becomes a hold (**boot-applied**) |
| `band` | enum | `eu868` | eu868 / us915 | the band an **unpaired** node pairs on (**boot-applied**); a paired node runs the band of its pairing |
| `addr` | addr | `auto` | hex / auto / random | SDK base: the node's 32-bit radio address |
| `identity` | str | *(empty)* | ≤ 32 chars | SDK base: friendly device name |

**Event master enables gate the whole path.** A disabled event is ignored *entirely*: not
reported over radio and not shown on the LED. The default is the coherent **gesture** scheme:
`click` + `hold` on, `press` + `release` off (a click is a quick press+release, so reporting all
four is redundant and their LED shapes blend on a tap). Enable `press`/`release` for raw-edge
reporting.

**Timing is recognition, not indication.** `click-timeout` and `hold-time` (and a fixed 30 ms
debounce) define what the physical input *means*; the LED feedback is a separate fixed indicator (below).

### LED behaviour

- **Boot signature (every TOWER board):** 500 ms off → 2 s on → 500 ms off
  (`Board::boot_indicator`), then the app's own behaviour begins. A 3-second power-on
  fingerprint common to all firmwares.
- **Per-event feedback (fixed constants, not configurable):** Press = a single 250 ms pulse ·
  Release = 250 ms · Hold = 1000 ms · Click = a **double-blink** (2 × 100 ms). The click's
  distinct shape is deliberate: a quick tap fires Press on the down edge and Release+Click
  together on the up edge, so a shared shape would blend on the one LED. The LED reacts only to
  *enabled* events.
- **Pairing:** unpaired = a double-blink every 2 s (the background) for 3 minutes after boot,
  then dark (the cue costs LED current, and an unpaired node may sit in a drawer); any button
  press, or a management request on the cable, shows it again for 3 minutes. Pairing (the
  handshake and the commit round) = a fast blink; afterwards the background goes dark when
  paired, or back to the double-blink (for 3 minutes) when the attempt left the node unpaired.

### US 915 (frequency hopping)

On `us915` the node follows its gateway's FCC §15.247 hop schedule (80 channels, 300 ms slots,
docs/firmware/radio.md *Spectrum-access modes*); every send goes out in a slot whose beacon it just heard,
on that slot's channel, and the downlink window is the rest of that slot.

- **Pairing.** Set `band=us915` while unpaired (the default is `eu868`). OTA pairing runs off the
  hop schedule, on the rendezvous carrier (915.0 MHz) at low power (about -6 dBm, under §15.249),
  so hold the node near the gateway; the gateway is there for a second at a time while its window is
  open (the 2 s between belong to the nodes it has) and, after a commit, until 5 s after the node's last
  commit uplink (30 s at the most), then hops again on the same clock. Cable pairing is unchanged (the
  `channel` it copies is not used on `us915`).
- **The first uplink after pairing, a reboot or a restart of the gateway** waits for the schedule:
  up to 24 s of receive, until the gateway passes the rendezvous channel. One send scans for 28 s
  (the main loop waits meanwhile: button events queue, up to 16). A management request on the cable
  ends a scan at once, and so does a button held for a second.
- **Afterwards** an uplink goes out within one slot (about 0.3 s), even after a long sleep: the
  node predicts the schedule on the crystal clock, widening its beacon window by the drift since
  its last beacon, and re-anchors (receive only) 15 min after its last beacon if it has sent
  nothing. A retry skips a random 0 to 3 slots (two nodes in the same slot collide).
- **Remote shell** replies go up one chunk per slot.
- **A listening node** (`radio_control`) pairs the same way and then stays on the schedule,
  receiving on each slot's channel, so its commands reach it in the current slot
  (docs/firmware/radio.md, "A listening node on the schedule"). Its loop finds the schedule
  itself (`node: hop schedule locked`, up to 24 s after a pairing, a reboot or a gateway
  restart) and its uplinks wait until then.

### Radio duty and backoff

The temperature is measured every `report-period` and sent when it changed or the heartbeat is
due. While uplinks go undelivered (the gateway switched off, out of range, the node removed),
the period doubles per consecutive miss up to `heartbeat`, so an orphaned node no longer spends
a confirmed uplink with every retransmission and ACK window on every period, forever. A delivery,
a button press, a downlink from the gateway, a management request on the cable or a new pairing ends
the backoff. Motion
uplinks go out at most once per 10 s: continuous motion (a node carried around) raises about two
tilt events a second, which emptied the EU duty budget in about 30 minutes and then got every
button uplink refused; motion inside the 10 s is coalesced and its latest face is sent when they
end. A duty refusal is logged but does not count toward the "re-pair" hint (nothing went out).
The accelerometer's interrupt line backs off the same way (1 s doubling to 5 min) when its
source register cannot be read (an I²C error) or when it stays high through 10 good reads in a
row that found nothing to report (a stuck line; real motion yields an event at least every 5),
instead of re-reading it in a loop (which once starved the executor until the watchdog reset
the node, a boot loop). A button held past `hold-time`, or
stuck, waits for the release edge instead of polling every 5 ms (the power-up gesture's clock
runs in the main loop, from the Press, so it does not need the polling).

### `button simulate <ms>`

Injects a synthetic press of `<ms>` (1..30000) through the **real** recognition machine
(debounce → click/hold classification) and on into reporting, the console "finger" for testing
without a physical press. A `100` ms press is a click (> debounce, < click-timeout); a `1500` ms
press is a hold; `6000` is the pairing hold (on a node that is not paired, or whose gateway does
not answer). On a paired node a press within 3 s of the runtime's boot flash is the power-up
gesture's (`7000` pairs, `22000` factory-resets, up to 30000). Used by the HIL gateway test. **Console
only:** over the radio it would let anyone who can publish a remote shell command inject clicks
into the event stream, or pair or factory-reset nodes after a reboot. Refused (`no Core button
here`, result 1) on a node whose runtime started without the button: the thermostat with the LCD
Module, where `lcd press core <ms>` presses it.

### Pairing (node side)

- **OTA**: a 5 s hold of the Core button, at any time (docs/firmware/taf.md): the LED blinks fast
  and the node pairs (X25519 key agreement, docs/firmware/radio.md "OTA pairing") with any gateway
  that has a window open. A listener learns nothing from it; an active attacker during the window
  is not detected (the cable is the way where that matters). With no gateway answering, a request
  goes out every ~0.65 s (one TRNG ephemeral serves them all, so the button stays responsive); a
  whole handshake takes ~0.6 s. On EU 868 the window is on the channel the gateway runs on (its
  `channel` setting), which a new node cannot know: it asks on its own channel first (0 on a new
  one), then on each of the others, 1.8 s on each, and keeps the one it was answered on. Without a working hardware TRNG the node refuses to pair
  (logged).
- **Commit round**: the new key is provisional (RAM only) until the gateway acknowledges an
  uplink under it: the node sends its `NodeInfo` confirmed (500 ms after the handshake, then up
  to 6 attempts 2 s apart, ~20 s in all) and only on an ACK persists `(gw_addr, key, band,
  channel)` in `NS_APP` and logs `node: paired with gateway 0x… (uid …)`. No ACK (a
  lost JOIN_CONFIRM, a full or failing gateway registry): it logs `node: pairing: gateway 0x… did
  not confirm (no ACK), key discarded` and stays unpaired, so another hold retries
  (the gateway's window stays open after a lost confirm). Before this round a lost confirm left a
  node that believed it was paired while the gateway dropped all its uplinks, recoverable only
  over USB. The one asymmetry left is the reverse, when every acknowledgement of the round is lost,
  or the node loses its power (or fails to write its EEPROM) before it saved the key: the gateway registered the node (it is in `tower nodes list`, never seen) while the
  node gave the key up; the gateway refuses that address's JOIN_REQ, so remove it there first.
- **Re-pair** (recovery): the same 5 s hold on a paired node whose gateway did not answer its last
  uplink runs the same OTA pairing; while the gateway answers, the power-up gesture does it
  (docs/firmware/taf.md). The current pairing stays in force, in RAM and in EEPROM and with its replay
  lane (`Net::try_peer_key`), unless the new one commits, so a hold that finds no window changes nothing. It is the way back for a node whose gateway forgot it (a removed node, a
  wiped or replaced gateway) and the way to move a node to another gateway. OTA pairing never
  re-keys an address a gateway still has registered (see the gateway side), so: **remove the node
  on its gateway (`tower nodes remove <node>`), open a window (`tower nodes add --ota`), then hold
  the button 5 s.** A paired node whose uplinks go unacknowledged 8 times in a row logs a hint
  saying so (`node: gateway 0x…: 8 uplinks unacknowledged; …`); it keeps sending, since
  the usual cause is range or a gateway that is off.
- **Cable**: on USB the node serves the management channel: `Describe` (role probe), `Provision`
  (host-minted credentials; the key never rides the shell history), and `JoinOpen`
  (host-initiated OTA join, commit round included: `Joined {gw_addr}` means the gateway
  acknowledged the key; a join that does not commit answers `MGMT_TIMEOUT`). After a `Provision`
  the node reboots into its new identity; watch for the fresh `Hello`.
  `Provision` answers `BAD_ARG` for a reserved address (`0` / `0xFFFFFFFF`) as either end, or a
  `gw_addr` equal to the node's own (effective) address (a shared `src` would collide CCM nonces).
  The key must be minted for that provision (the CLI's cable pairing mints one every time): it
  rides the board's TX counter from where it stands, so an old key on a fresh board (a
  replacement pinned to the old node's address) would repeat that key's nonces.
- The node runs its net layer **registered peers only**: it accepts radio frames from its
  gateway and nothing else, sends to nobody else, and while pairing accepts host frames only if
  they are addressed to itself. Its
  `NetConfig::key` is all-zero, not the link key; the commit round's `NodeInfo` goes to the
  gateway the handshake named, registered in RAM as a peer under the provisional key. A gateway
  the peer table refuses (a reserved address, or the node's own: its `addr` set to the
  gateway's) leaves the radio off with an error at boot, and discards a pairing before anything
  is sent under its key (`JoinOpen` answers `BAD_ARG`): nothing is ever sealed under another key
  with a colliding `src`.
- The node persists its gateway's replay lane on **every** accepted downlink (a handful per
  boot; the provisional peer of a commit round too), so a recorded downlink cannot be replayed
  after a reboot; a stored provisioning record
  with no TX watermark beside it boots TX-locked (docs/firmware/radio.md, *Counters, replay &
  persistence*).

---

## The gateway dongle (`radio_gateway`)

One main loop owns `Net` + the registry + the queue (no `&mut Net` shared across tasks) and
multiplexes: recv slices, management requests, the pairing window, and the stats tick.

**Registered nodes only.** The gateway runs its net layer with the default lane off
(`Net::set_default_lane(false)`): a frame from any address not in the registry/peer table (never
paired, or removed) is dropped on its clear header, before CCM and before any ACK, and never
reaches the host. Its `NetConfig::key` is derived from its own (cleartext) address and is **not a
secret**; with the default lane on, anyone could seal "uplinks" under it from an arbitrary address
(e.g. a removed node's). Re-transmits of a node's last confirmed frame are re-ACKed at most 9
times per counter, so a replayed capture can't drain the EU duty budget through ACKs.

**Replays across a gateway reboot.** The gateway persists each node's replay lane only every
32 accepted uplinks (EEPROM wear: its lanes see every uplink), so after a reboot it accepts up to
31 already-seen counters per node once more. Every `Uplink` frame carries the node's counter, and
the host (`tower gateway`) publishes each node's counters strictly increasing: a replayed uplink
at or below the highest it published is dropped and logged, not published as a new event. A
node's counter only grows (it jumps to its next reserved block on a node reboot); a `node_add`
re-key resets the host's record. The record is RAM-only: a host restarted together with the
dongle starts without one (docs/security-model.md, 4.1).

### Node registry (`tower_gateway::registry`, EEPROM)

Paired `(id, key, key_day, flags, table, name)` records, persisted in `NS_APP` postcard **buckets**, never
RAM-resident (bucket locals are ~270 B of transient stack), mirrored into the net peer table at
boot. `PER_BUCKET = 5`, `BUCKETS = 4` (20 slots ≥ capacity), **`CAPACITY = 16`** (matches the net
layer's `MAX_PEERS`), `MAX_NAME = 16`. `table` is the host's, the fingerprint of the node's property
table ([taf.md](taf.md), *A node describes itself*; `0` = unknown): a pairing or a `NodeAdd` stores
`0`, the host stores it with `NodeUpdate` when the node's `NodeInfo` names another one, and reads it
back in `NodeEntry`, so a restarted host can read every node at once; the gateway never interprets
it. `key_day` is the day the gateway
took the key, in its own time (*Key renewals*, below). Written only on
add/remove/rename/pairing-commit and such a change of table, never per-uplink (that would burn the
part). Keys: `KEY_FORMAT = 0x80`, buckets from
`KEY_BUCKET_BASE = 0x81`, clear of every node app's records ([taf.md](taf.md), *EEPROM keys*), so
a board keeps its pairing as a node while it serves as a gateway, and the registry while it runs a
node app. The format marker is stamped once, on a fresh store (not rewritten
on every boot); a marker of another value (firmware from another checkout) leaves the registry
untouched: it is not
interpreted, `NodeAdd` and `PairingOpen` answer `MGMT_STORAGE`, and no bucket is written. A
bucket that is present but cannot be read or decoded reads as empty (its nodes stop working,
the rest of the network does not) and is never written over: a new node goes to another bucket,
or the add answers `MGMT_STORAGE`.

Two more buckets (`NEXT_BUCKETS`, locals `0x85..=0x86`) hold the new keys of key renewals that
their node has not proved yet ([radio.md](radio.md), *Key renewal*), up to one for every node;
mostly they are empty. `set_next` saves a new key next to the record's, `promote` makes it the
record's once the node has proved it, and in that order: the record first, then the new key's entry
goes, so a power cut in between leaves one key named twice, never the wrong one alone. Removing a
node, or giving it another key, takes its new key along. Every write is read back, and that decides:
one that did not land is an error and the renewal is tried again later, one that landed counts,
whatever it reported.

### Key renewals (`tower_gateway::renewals`, RAM-only)

`NodeRenewKey` puts a node on the list of those whose key is to be replaced
([radio.md](radio.md), *Key renewal*, has the exchange, the pauses between two attempts and what a
power cut does). It stays there until it proved the new key. One exchange at a time: from the node's
ANSWER until it took DONE the gateway sends that node nothing else (a queued downlink waits), and the
other nodes are served as always. A node that has a queued downlink gets that first. The messages of
the exchange are the gateway's own; the host sees none of them as an uplink.

The gateway puts a node there by itself, too, once its key is `key-renewal` days old (30 by default).
It has no clock that goes on without power, so it counts the hours it runs (`RunHours`, local `0x87`,
one small EEPROM write an hour): a gateway that runs eight hours a day renews every three months. It
looks at the ages at boot and once an hour. The node keys that came due at the same time go one after
the other, each when its node is heard. The host learns of these renewals at their end
(`RadioStat::KeyRenewed`).

At boot, a node with a new key in the registry (the power went in the middle) is taken with both
keys and put back on the list, and so is one whose key is old. The host's other requests are lost with
the RAM; `NodeEntry.renewing` says so to a host that asked.

### Downlink queue (`tower_gateway::queue`, RAM-only)

Opaque host-built `NodeCmd` envelopes awaiting delivery: after a sleeping node's next uplink, or
at once to a listening node. Global pool
`QUEUE_CAP = 4`, per-node FIFO `PER_NODE_CAP = 2`, `MAX_ITEM = 74` B. Stable monotonic `u16` ids
(from 1; `0` reserved = "not a queue item" in `RadioStat::Tx`). TTL expiry drops stale items and
reports `TX_EXPIRED`. **The queue is RAM-only:** a gateway reboot drops it, made visible by the
`Hello` `session_id` bump; the host fails every pending shell command ("gateway rebooted; command
lost"), which its client sends again, and queues the values to set again by itself. Delivery: each confirmed uplink's ACK carries a
*pending* flag; when set, the node opens a short RX window and the gateway delivers one item per
uplink cycle. A **listening** node (its registry flag `NODE_FLAG_SLEEPING` clear; the host sets
the flag from the node's `NodeInfo.sleeping`) keeps its receiver on, so it is not waited for: the
main loop sends its first queued item at once. On US 915 that is in the current hop slot, on
that slot's channel, 125 ms into the slot when no uplink was heard before (an uplink has the
slot, and the item the next one; docs/firmware/radio.md, "A listening node on the schedule").
After an uplink whose ACK carried the pending flag, such a node too waits for the item before it
sends anything else.
A listening node that does not ACK is tried again after a pause of its own, 2 s doubling per miss
up to 64 s and cleared by any uplink from it or a delivery (`tower_gateway::listen`; an attempt
the gateway could not transmit at all, for its duty budget or a busy channel, waits 2 s without
counting as a miss), while the next listening node that is due goes first: an absent node neither holds up the others'
commands nor keeps the radio out of receive. The TTL still ends the attempts. An attempt is one
send with a repeat on EU 868, and two hop slots, one transmission each, on US 915. The node's
class is marked on its queued items when one is queued and when the host changes the flag
(`Queue::set_listening`), so the loop asks the queue, not the registry in EEPROM, which node to
send to.

### Settings

| setting | kind | default | range / values | effect |
|---|---|---|---|---|
| `stats-period` | uint ms | `500` | 0..60000 | ambient channel-RSSI cadence; `0` = off. `StatsConfig` overrides at runtime. The sample is the RSSI latched by the latest idle receive-slice timeout (no separate deaf measuring window); a tick with no fresh idle sample (every slice caught a frame) is skipped |
| `band` | enum | `eu868` | eu868 / us915 | radio band (**boot-applied**); `us915` runs FCC §15.247 frequency hopping as the hop master (80 channels; `gateway status` shows the channels used and the per-channel airtime) |
| `channel` | uint | `0` | 0..2 | radio channel (**boot-applied**; not used on `us915`, which hops); a stored value outside 0..2 (another app's record: the data EEPROM survives a reflash) is ignored with `gateway: channel setting out of range (n), using channel 0` |
| `keyed-join` | bool | `on` | on/off | answer keyed joins (E4) from registered nodes; off = refuse them (logged). Re-read every 2 s, no reboot needed |
| `key-renewal` | uint days | `30` | 0..200 | how old a node's key gets before the gateway replaces it by itself (*Key renewals*, above); `0` = only when the host asks. In days of running, read at boot and once an hour |
| `addr` | addr | `auto` | hex / auto / random | SDK base: the coordinator's radio address |
| `identity` | str | *(empty)* | ≤ 32 chars | SDK base: friendly name |

### Pairing (gateway side)

- **OTA**: host sends `PairingOpen{window}` (no key: the link key is derived by the X25519 key
  agreement); the gateway fixes the window's end (`window` after the request's arrival),
  precomputes its first ephemeral (~0.2 s; no hardware TRNG → `UNSUPPORTED` and an error log),
  opens the radio window, and on a completed handshake (a valid JOIN_CONFIRM under the derived
  key) commits the registry entry (flags `UNNAMED` until the host auto-names it from the first
  `NodeInfo` via `NodeUpdate`), logs `gateway: node 0x… paired` and answers the *delayed*
  `Paired {addr}`, or `MGMT_TIMEOUT` on expiry. **OTA pairing only adds new nodes:** a JOIN_REQ from an address that is already registered (or reserved, or
  the gateway's own) gets no answer, and the gateway logs `net: pairing: join request from 0x…
  refused: already registered, remove it to re-pair` (at most once per 10 s, with a count). The key agreement is
  unauthenticated, so answering would let anyone re-key a registered node by joining *as* it. **To
  re-pair a known node (e.g. after a factory reset, or with a 5 s hold of its button), `NodeRemove`
  it first**, then open the window. The registry commit is insert-only as a backstop
  (`registry::add_new`; an existing address answers `BAD_ARG`). The host hears of such a node, once per
  window (`RadioStat::JoinRefused`), and says so where the person looks: the TUI's pairing panel,
  `tower nodes add --ota`, `refused` on `gateway/pairing`.
- **The window closes on the first commit**, and the very next loop turn serves receive slices
  again: the joined node's commit round (its first confirmed `NodeInfo` under the new key,
  docs/firmware/radio.md) is ACKed and forwarded like any uplink.
- **The nodes that are there go on** while a window is open: their events and reports are taken, and
  commands reach them. On EU 868 every frame is on the one channel, and the gateway looks at each
  (`Net::open_pairing` returns what `Net::recv` would). On US 915 pairing has a carrier of its own, so the
  gateway takes turns: 1 s on the pairing carrier, in which a joining node asks at least once, then 2 s on the
  hop schedule. Only the pairing itself holds it, for the handshake (~1 s) and on US 915 until the new node's
  first uplink has its ACK (5 s after it). In the simulator, 288 of 288 clicks and as many commands to a
  listening node got through such windows on US 915 (`the_others_go_on_while_a_pairing_window_is_open`);
  before (until 2027-01-01) none did, on either band.
- A JOIN_REQ is answered only while a whole handshake (~1.0 s) still fits before the
  window's end (`net: pairing: join request from 0x… refused: the window closes before a
  handshake could finish`), so no node is committed after the host was told the window expired. A commit can
  still take a few seconds past the window (its registry write may absorb a synchronous EEPROM
  compaction, ~5.2 s); `tower gateway` waits the window plus 15 s, and reports a `Paired` that
  arrives even later (`node … paired after the window's answer timed out`, plus the
  `gateway/pairing` topic) instead of dropping it.
- **Watchdog**: the main loop checks in at its top, after the management requests and after each
  pairing slice, so no stretch between check-ins (the 10 s liveness gate) stacks a PairingOpen's
  ephemeral, a pairing slice's handshake and a commit's EEPROM compaction.
- **Cable**: the host (which alone can reach the node's serial port) provisions the node
  directly, then registers it on the gateway with `NodeAdd{addr, key, name, flags, tx_floor,
  rx_floor}` (both floors 0: the key is freshly minted). `NodeAdd` answers `BAD_ARG` for `0`,
  `0xFFFFFFFF` or the gateway's own address; for an already-registered address it **overwrites**
  the record (an authenticated, host-side re-provision). A node re-added under a **new** key starts
  a fresh replay lane (its counter may have restarted); under the same key it resumes its old one.
- **Moving keys** (a replacement dongle, or this one after a factory reset): `NodeRevealKey`
  answers the key with two counter floors, `tx_floor` (this gateway's durable TX watermark,
  above every counter it sent under any key) and `rx_floor` (the node's last-seen). A `NodeAdd`
  of that key elsewhere passes them back: the gateway first raises its own TX counter to
  `tx_floor`, durably (watermark written and read back; `MGMT_STORAGE` and nothing stored if that
  fails), then stores the key and starts the node's lane at `rx_floor`. Without that, a gateway at
  the same address whose counter restarted would repeat every `(key, gw_addr, counter)` nonce of
  the old one: a CCM break, invisible on the air, since a node does not check an ACK's own
  counter. The floors are a **snapshot**: read them from the live gateway when the keys move,
  and let it send nothing more under them; a key read earlier (a backup), or one exported with
  `tx_floor = 0xFFFFFFFF` (that gateway lost its watermark; `NodeAdd` answers `BAD_ARG`), cannot
  move to a gateway at the old address: re-pair those nodes. The CLI side: `tower nodes show
  <node> --keys --json`, then the `node_add` RPC with `tx_floor` / `rx_floor` (docs/cli/cli.md).
- **Keyed join (E4)**: a node registered with `NodeAdd` may also join on air under its own
  key (docs/firmware/radio.md "Keyed join"): the gateway answers it inside the normal receive slice, with
  no window and nothing to commit, and logs `node … joined (keyed)`. The node learns the
  gateway's address that way: a node provisioned by cable or in the factory finds its gateway
  without a pairing window, and a replacement gateway that imported the node keys (`NodeAdd` of
  each entry of the old registry, read with `NodeRevealKey`, with its floors: *Moving keys*
  above) is re-joined without re-pairing. The `keyed-join` setting (default `on`) is the
  operator's switch; a refused keyed join (switched off, unregistered address, wrong key, stale
  counter, ...) is logged as `net: keyed join from 0x0000ab12 refused: <reason> (<n> since the
  last report)`, at most one line per 10 s. A node re-provisioned with a new key (and a
  restarted counter) joins fine after its `NodeAdd`. A counter restarted under the unchanged key
  would show up as `stale counter`, but by then its frames have already reused nonces on air:
  that is why it must not happen (a fresh key per provision, the fail-closed boot, the floors),
  not a state to recover from by re-adding.

### RAM budget

flip-link splits the 20 KB SRAM into **statics at the top** (`.data`/`.bss`/`.uninit`) and the
**stack below** them, so a stack overflow faults below the RAM base instead of silently corrupting
`.bss`. Everything an app keeps *resident* eats the statics half and shrinks the stack half:

| App | Statics | Stack budget | Peak, SWD stack-paint, 2026-07-11 (newer: below) |
|---|---:|---:|---|
| `radio_button` | ~10.8 KB | ~9.4 KB | **~6.8 KB** (radio-send + button + KV; stable under compaction churn) |
| `radio_gateway` | ~11.4 KB | ~8.6 KB | ~3.3 KB console-idle; deep registry/mgmt paths not bench-driveable standalone, **est. ~7.5 KB** |

The statics are **~67 % async task futures**: Embassy stores each task's across-`await` state
resident, so `__embassy_main`'s future alone is ~4.3 KB (the app's own main-loop state, not
framework overhead). That's *why* the stack peak is only ~7 KB and not ~15: async trades a deep
transient stack for resident static state. It also means growing resident state (a bigger
`MAX_PEERS`, more buffers held across awaits) shrinks the stack directly, which is how an
early over-budget gateway build HardFaulted at boot (stack overflow; flip-link now makes that a
link/boot fault, not `.bss` corruption). Hence `MAX_PEERS` **16** (not 32), the registry on
EEPROM (transient bucket locals), the 4-item queue, and 12-byte packed link stats.

**Guard:** `just ram-budget` (and CI) fails if any product bin leaves less than an 8 KB stack.
It is a regression tripwire so a future-inflating change is caught at PR time, not at a bench HardFault.
Re-check `just size app radio_gateway` after growing anything resident; if a bin genuinely
needs more, raise the floor *and re-measure the high-water mark on hardware*, don't just nudge it.

**Measured high-water:** the boot painter (`stack::paint`) fills the free stack with a sentinel
and `system stack print` reports how much was overwritten. The HIL test
`gateway_stack_high_water_within_budget` drives the deepest console-reachable paths (fill the
registry across all EEPROM buckets → the ~270 B bucket-codec local + a KV flip, push queue items,
list the whole registry → mgmt chunking) and reads it back: **5,764 B of 10,160 B** (2027-01-01).
Before that day's change it was 8,372 B, over the test's 8 KB limit: the main loop's frame alone was
4,640 B, as the compiler kept in it what the start and the management requests need for a moment.
They have frames of their own now (`Outlined`, taf.md, "RAM") and the loop's is 1,464 B.
The radio-bridge path (`net.send`) is exercised by `gateway_bridges_push_button_end_to_end`.

---

## Remote shell over the radio

The full round-trip for a sleeping node (asleep between events; a listening node skips the wait,
see below):

1. Host encodes `NodeCmd::Shell{epoch, cmd_id, line}` (random per-process `epoch` for
   at-least-once de-dup) and `QueuePush`es it to the gateway.
2. The gateway holds it; the next uplink's ACK advertises the pending flag.
3. The node opens a short RX window, decodes the `NodeCmd`, and runs `line` through
   `shell::remote_page` (the same command tree the console uses): it runs the handler again for each
   page of the output, so an unbounded reply (`help`, `export`, `system settings print`) is never
   truncated at a fixed buffer. The reply streams back as `NodeMsg::Shell` chunks (each reply's ACK
   re-flags pending, chaining the queue).
4. The gateway forwards the chunks as `Uplink` frames and reports delivery via `RadioStat::Tx`.
   A chunk proves the command delivered: if the gateway has not reported it so (the node's ACK of
   the downlink was lost), the host drops the item from the gateway's queue (`QueueDrop`), or the
   gateway would send it again after each of the node's uplinks, every chunk of the reply
   included, out of receive for ~0.5 s each time (the node does not listen mid-reply).

A **listening** node (`radio_control`) gets the line at once: step 2 does not wait for an
uplink, and the reply is back within about one radio round trip (bench, EU 868: queued to
answered in 0.77 s, a property `set` reported in 0.67 s; `hil/tests/listening.rs` holds both to
2.5 s). On US 915 the line goes out in the current hop slot and the reply comes up one chunk
per slot, a `set`'s report in the slot after the delivery (about 0.4 to 0.7 s; the same test
runs there when the gateway's `band` is `us915`).

No tab completion over the air; completion is a per-transport feature the radio transport
doesn't offer.

**Console-only commands.** A few commands are refused over the radio with result **5
(`R_DENIED`)** and run only from the node's USB console: `system eeprom wipe` (a factory reset
must be physical; it erases the pairing key) and `system settings set` of an address setting
(re-addressing a live node over the air orphans it). `system reboot` still works remotely. Anyone
who can reach the gateway's MQTT broker can queue remote shell lines, so this is the backstop
that keeps a broker-level intruder from unpairing the fleet (see the access policy in the
[CLI manual](../cli/cli.md)). App commands opt in with `Entry::cmd_console_only` (for
example `radio_control`'s `strip limit` and `strip save`); see [console.md](console.md).

---

## Building, flashing, testing

```bash
just build app radio_button      # or radio_gateway
just run   app radio_button      # build + flash + open the console TUI
just size  app radio_gateway     # on-chip footprint (watch the RAM budget)
```

The end-to-end product path is covered by the HIL bench group `hil/tests/gateway.rs` (two boards,
`#[ignore]`d): cable-provision the node, bridge a simulated `button simulate 100` click, run a
remote shell command through the downlink queue, and assert the `RadioStat` stream. The group is
driven from the HIL harness (`hil/`) with `just bench` there (or `just hil bench` from the repo root);
it flashes real hardware.

## See also

- [`radio.md`](radio.md): the secured radio stack (CCM, confirmed delivery, pairing handshake,
  FHSS, duty cycle) this product rides on.
- [`console.md`](console.md): the console framing, the full MsgType table, and the settings
  framework (`Kind`, base settings, result codes).
- The [CLI manual](../cli/cli.md) (*Gateway & MQTT bridge*): the host commands (`tower gateway`, `tower nodes`,
  `tower net`).
- The [MQTT API reference](../cli/mqtt-api.md): the MQTT topic tree, its payloads and the RPC ops (the gateway's
  public API).
