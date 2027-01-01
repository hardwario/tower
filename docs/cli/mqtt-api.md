# TOWER gateway: the MQTT API

`tower gateway` bridges a Radio Dongle running the `radio_gateway` firmware to MQTT. Its
topic tree is the public API of a TOWER radio network: telemetry and node state flow out of it,
management requests and remote shell lines flow into it. This page is the reference for
integrators (Node-RED, Home Assistant, custom backends) who talk to the gateway over a broker
and never read its source. The `tower nodes` and `tower net` commands are clients of exactly
this API.

For the product (the button node, the Radio Dongle, pairing, the downlink queue) see
[`docs/firmware/gateway.md`](../firmware/gateway.md); for running the bridge and its
flags see the [CLI manual](cli.md) (*Gateway & MQTT bridge*); for the threat model
see [`security-model.md`](../security-model.md).

## 1. Overview

**What is published.** The bridge mirrors the dongle's node registry into retained topics,
decodes every uplink of a registered node into its **properties** (retained states, events),
publishes the gateway's health, statistics and pairing state, streams radio
diagnostics, and serves management requests (RPC) and remote shell lines. Only nodes in the
gateway's registry are ever published; an uplink whose radio counter is not above the last one
published for that node is dropped (a replay after a dongle reboot), so per node `counter`
values only grow within one bridge run (a `node_add` re-key restarts them).

**Prefix.** Every topic lives under a prefix, `tower/` by default (`tower gateway --prefix`).
Surrounding slashes are trimmed and one trailing `/` is added (`tower` and `tower/` are the
same); an empty prefix puts the tree at the broker root; `+`, `#` and NUL are refused. Clients
must use the same prefix (`tower nodes --prefix`). Two gateways on one broker need two
prefixes, e.g. `tower/site-a/` and `tower/site-b/`. The topics below are written without the
prefix.

**Node addressing.** A node is addressed by its fixed 32-bit radio address, written `0x`
followed by exactly 8 lowercase hex digits (`printf "0x%08x"`): `nodes/0x0000ab12/...`. Names
are mutable metadata that live only in payloads; topics never contain them. The bridge also
accepts upper case (`0X0000AB12`) where it parses an address, but always publishes lower case,
so use lower case everywhere.

**QoS and retain.** The bridge publishes and subscribes with QoS 1 (at least once): a message
can arrive twice, so de-duplicate events on `(addr, counter)` and responses on their `id`.
State topics are retained (the latest value is what a new subscriber gets); events, responses
and diagnostics are not. Publish requests with QoS 1 and **never retained** (see 4.1).
On every (re)connect to the broker the bridge republishes its whole retained state
(`gateway/status`, `gateway/stats`, `gateway/pairing`, every `nodes/{addr}` with its
`shell/pending` and its `state/{prop}` values). When the broker is slow or unreachable the bridge drops radio diagnostics
first and keeps state and events (the oldest held events are shed only after a long outage).
An event or an answer the broker had not acknowledged when the connection broke is published again
on the next one, so it may come twice but does not get lost.

**Subscribe to a whole tree with QoS 0 on the embedded broker.** It hands a connection at most
100 retained messages at QoS 1 or 2, however many subscriptions they come from, and up to 1000 per
subscription at QoS 0 (a limit of rumqttd, its broker). A network of 16 nodes retains more than 100
(some 25 per node), so a client that reads `tower/#` or `tower/nodes/#` for the values that are
there subscribes with QoS 0. What is published after the subscription is not limited. An external broker
has limits of its own (Mosquitto queues 1000 messages per client, its `max_queued_messages`).

**Last will.** The bridge connects with a last will on `gateway/status`: retained, QoS 1,
payload `{"state":"offline","schema":8}`. The broker publishes it when the bridge's connection
drops (the process exits or is killed, or its link stays silent for one and a half keep-alive
periods; the bridge uses 15 s), so a subscriber sees a dead gateway without timing anything
itself. The embedded broker lives in the bridge process and goes away with it, so the last will
matters on an external broker.

**Schema version.** `gateway/status` carries `schema`, the version of this whole topic and
payload tree, currently **8**. It is bumped with any change a subscriber would notice: a topic
or key renamed, removed or retyped. Additions (a new key, a new topic) do not bump it, so ignore
keys you do not know. A client reads the retained `gateway/status` (the last will carries
`schema` too) and, if `schema` is not the version it was written for, refuses to interpret the
tree: stop, report it and update the integration (or the gateway host). There is no negotiation
and no compatibility mode; `tower net status` exits 125 on a mismatch. `schema` is unrelated to
the serial and radio schema tags shown in `wire`.

**Conventions.** Every payload is UTF-8 JSON except the empty payload that clears a retained
topic. `ts` is Unix time in seconds from the bridge host's clock at publish time. RSSI values
are dBm. Key order inside an object is not significant (RPC `data` objects come with their keys
sorted). Use a unique MQTT client id; the bridge connects as `tower-gateway-0x<addr>` and the
`tower` CLI as `tower-cli-<pid>`.

### Access policy and connecting

`tower gateway` either hosts an embedded broker (the default) or connects to an external one
(`--mqtt [mqtts://]HOST[:PORT]`). The **embedded broker's** access policy depends on where it
listens (`--broker ADDR:PORT`; default `127.0.0.1:1883`, or `127.0.0.1:8883` with TLS):

| Bind address | Login | TLS | Result |
|--------------|-------|-----|--------|
| loopback (`127.0.0.0/8`, `::1`) | none | either | anonymous, by design |
| loopback | set | either | login enforced |
| anything else (incl. `0.0.0.0`, `::`) | none | either | refused at startup |
| anything else | set | on | login enforced, over TLS |
| anything else | set | off | refused, unless `--broker-allow-plaintext` (then served, with a warning) |

The login is `--mqtt-user` (or `TOWER_MQTT_USER`) plus the password in `TOWER_MQTT_PASSWORD`; it
is the one account the broker accepts, and every client needs it. TLS is
`--broker-tls-identity broker.p12` (a PKCS#12 server identity, its password in
`TOWER_BROKER_TLS_PASSWORD`). The TLS port speaks TLS only (minimum TLS 1.2), the server
certificate must name the host clients dial, and client certificates are not requested
(authentication is the login). On an anonymous loopback broker any local user or process can
drive the gateway, read node keys and queue remote shell lines, just as anyone who can open the
dongle's serial port could.

The embedded broker speaks **MQTT 3.1.1 over TCP** (no MQTT 5, no WebSocket listener) and caps
packets at 64 KiB. With an **external broker**, its own authentication and ACLs apply; the
bridge logs in with `--mqtt-user` / `TOWER_MQTT_PASSWORD` and uses TLS with `mqtts://`
(`--mqtt-ca` adds a private CA, `--mqtt-client-identity` presents a client certificate). Anyone
who can publish on `gateway/cmd` or `nodes/+/shell/req` controls the network, and anyone who can
subscribe to `gateway/rsp/+` or `gateway/cmd` can see node keys (section 4.3), so restrict those
topics with the broker's ACLs.

Connecting with the Mosquitto clients:

```sh
# Embedded broker on loopback (anonymous)
mosquitto_sub -h 127.0.0.1 -t 'tower/#' -v

# Embedded broker served off loopback with TLS and a login, private CA
mosquitto_sub -h gateway.local -p 8883 --cafile ca.pem -u ops -P "$TOWER_MQTT_PASSWORD" \
  -t 'tower/#' -v
```

Dial a name the broker certificate holds (`gateway.local` above, or an IP address listed in its
subject alternative names). Making the CA and the broker identity is shown in the
[CLI manual](cli.md) (*MQTT over TLS*).

## 2. Topics

Under the prefix; "gateway" in the second column means the bridge publishes, "client" means
clients publish and the bridge subscribes. Everything is QoS 1.

| Topic | Published by | Retained | Payload |
|-------|--------------|----------|---------|
| `gateway/status` | gateway (+ last will) | yes | [Status](#gatewaystatus) |
| `gateway/stats` | gateway | yes | [Stats](#gatewaystats) |
| `gateway/pairing` | gateway | yes | [Pairing](#gatewaypairing) |
| `gateway/cmd` | client | **never** | [RPC request](#41-protocol) |
| `gateway/rsp/{id}` | gateway | no | [RPC response](#41-protocol) |
| `nodes/{addr}` | gateway | yes (empty = removed) | [Node](#nodesaddr) |
| `nodes/{addr}/state/{prop}` | gateway | yes (empty = gone) | [Property state](#nodesaddrstateprop) |
| `nodes/{addr}/event/{prop}` | gateway | no | [Property event](#nodesaddreventprop) |
| `nodes/{addr}/set/{prop}` | client | **never** | [Set a property](#nodesaddrsetprop) |
| `nodes/{addr}/uplink` | gateway | no | [Raw uplink](#nodesaddruplink) (diagnostic) |
| `nodes/{addr}/key-renewed` | gateway | no | [Key renewed](#nodesaddrkey-renewed) |
| `nodes/{addr}/shell/req` | client | **never** | [Shell request](#5-remote-shell) |
| `nodes/{addr}/shell/rsp` | gateway | no | [Shell response chunk](#5-remote-shell) |
| `nodes/{addr}/shell/pending` | gateway | yes | [Pending queue mirror](#nodesaddrshellpending) |
| `tables/{fingerprint}` | gateway | yes | [Property table](#tablesfingerprint) |
| `radio/rssi` | gateway | no | [Ambient RSSI](#radiorssi) (diagnostic) |
| `radio/rx` | gateway | no | [Received packet](#radiorx) (diagnostic) |
| `radio/tx` | gateway | no | [Transmit outcome](#radiotx) (diagnostic) |

The diagnostics (`radio/*`, `nodes/{addr}/uplink`) are high-rate and worthless once stale: they
are dropped first under broker back-pressure and not sent at all while the broker link is down.

## 3. Payloads published by the gateway

### `gateway/status`

Retained. Published when the bridge connects to the broker, when the serial link to the dongle
goes up or down, and when the dongle reboots or answers an identity probe.

| Field | Type | Meaning |
|-------|------|---------|
| `state` | string | `online` (the dongle's serial link is up), `degraded` (the bridge runs but has lost the dongle; nothing new arrives and requests fail at once), `offline` (the last will: the bridge is gone) |
| `schema` | number | Version of this API (section 1), currently `8` |
| `gateway` | string | The dongle's radio address, `0x%08x` |
| `firmware` | string | Firmware name the dongle reports (`radio_gateway`) |
| `firmware_version` | string | Its version string, e.g. `v0.1.0` |
| `session_id` | number | The dongle's console session id from the last boot announcement this bridge saw; `0` until one is seen (the one at attach is consumed by the startup probe). A change means the dongle rebooted and its RAM downlink queue was lost |
| `wire` | string | The bridge's serial and radio schema tags, `console 0xXXXX radio 0xXXXX` (diagnostic; firmware and `tower` from the same checkout show the same tags) |
| `serial_port` | string | Serial port the bridge uses; after a reconnect, the port the dongle came back on (the bridge follows it by its USB serial number, never another device under the old name) |
| `serial_up` | bool | The serial link to the dongle is up |

```json
{"state":"online","schema":8,"gateway":"0x0000ab12","firmware":"radio_gateway","firmware_version":"v0.1.0","session_id":7,"wire":"console 0x1234 radio 0xabcd","serial_port":"/dev/ttyACM0","serial_up":true}
```

The last will carries only two keys, so parse every other field as optional:

```json
{"state":"offline","schema":8}
```

### `gateway/stats`

Retained, refreshed every 10 s, on every (re)connect, and when a registry refresh finds another
number of nodes. Counters are the bridge process's, not
the dongle's.

| Field | Type | Meaning |
|-------|------|---------|
| `uptime` | number | Seconds since `tower gateway` started |
| `nodes` | number | Registered nodes |
| `uplinks` | number | Uplinks published since the bridge started |
| `queued` | number | Remote shell commands this bridge has pending, all nodes (queued on the dongle, or delivered and awaiting the reply) |
| `rssi` | number or `null` | Last ambient channel RSSI sample, dBm; `null` before the first |
| `channel` | number or `null` | Radio channel of that sample (on US 915, band `1`, the hop channel, `0` to `79`); `null` before the first |

```json
{"uptime":3600,"nodes":2,"uplinks":42,"queued":1,"rssi":-98,"channel":3}
```
```json
{"uptime":3600,"nodes":2,"uplinks":42,"queued":1,"rssi":null,"channel":null}
```

### `gateway/pairing`

Retained. The OTA pairing window (section 6). Published on every change, every second while a
window is open, and on every (re)connect.

| Field | Type | Meaning |
|-------|------|---------|
| `state` | string | `open` (a window is open) or `idle` |
| `remaining` | number | Seconds until the window closes; only while `open` (it can sit at `0` for up to 15 s while the dongle finishes the window) |
| `joined` | string | Address of the node that joined; present only on the `idle` message that ends a window with a join (or reports a late join) |
| `refused` | string | Address of a node that asked to join in this window and is registered already (the last of several); only while `open`. It gets no answer: `node_remove` it first |

```json
{"state":"open","remaining":45}
```
```json
{"state":"open","remaining":40,"refused":"0x0000ab12"}
```
```json
{"state":"idle"}
```
```json
{"state":"idle","joined":"0x0000ab12"}
```

`refused` is for the person who holds the node's button: the node sees only that nobody answers.

The retained join result stays until the next pairing state change or the bridge's next broker
(re)connect, which republishes `{"state":"idle"}`.

### `nodes/{addr}`

Retained, one per registered node; an **empty payload** (not JSON) clears it when the node is
removed. Republished on registry refreshes (bridge start, `node_list`, adds, renames, pairing,
a dongle reboot, a serial reconnect), on each of the node's `NodeInfo` heartbeats, when a remote command is
queued for it, and on every broker (re)connect. The same object is an element of the
`node_list` RPC answer.

| Field | Type | Meaning |
|-------|------|---------|
| `addr` | string | The node's radio address, `0x%08x` |
| `name` | string | Friendly name, at most 16 bytes; `""` while `unnamed` |
| `kind` | string | What the node is, in a word: the `name` in its property table (`button`). Until the bridge has the table, the name in the node's firmware name (`radio_button` is `button`); `""` until it has heard either |
| `table` | string or `null` | The fingerprint of the node's property table, `0x%08x`: the `{fingerprint}` of [`tables/{fingerprint}`](#tablesfingerprint). `null` until the bridge first hears the node's `NodeInfo` (and from a value that says the board was flashed with another app, until the next `NodeInfo`), and for firmware without a table. The bridge keeps it in the gateway's registry, so after a bridge restart (also on another host or with another broker) it is known from the start |
| `sleeping` | bool | The node sleeps between uplinks (downlinks wait for its next uplink) |
| `unnamed` | bool | No name assigned yet; the bridge auto-names the node `<kind>:<n>` (e.g. `button:0`; the kind clipped so the name fits 16 bytes, e.g. `greenhouse-mon:0` for a `radio_greenhouse_monitor`) on its first heartbeat |
| `last_seen` | number or `null` | Seconds since the node's last uplink when the bridge published the object: the dongle's count at the last registry refresh, or `0` at an uplink the bridge has seen since, aged by the bridge until it publishes. A retained copy is as old as its publish, so for liveness take a live one, the `ts` of the node's events or a fresh `node_list`. `null` = not heard since the dongle booted |
| `rssi` | number or `null` | RSSI of the last uplink, dBm; `null` = none yet |
| `uplinks` | number | Uplinks since the dongle booted |
| `queued` | number | Commands for this node not yet delivered: the items queued on the gateway (at least the commands this bridge queued there and the node has not taken; kept current by the bridge as it queues them and the node takes them, so the object is published again then) and the sets waiting in the bridge for room |
| `renewing` | bool | The node's key is being replaced: asked for with [`renew_key`](#renew_key) and not finished. A renewal the dongle begins by itself shows at its end only ([`key-renewed`](#nodesaddrkey-renewed)) |

```json
{"addr":"0x0000ab12","name":"kitchen","kind":"button","table":"0x1234abcd","sleeping":true,"unnamed":false,"last_seen":3,"rssi":-67,"uplinks":12,"queued":1,"renewing":false}
```

On an external broker, a retained `nodes/{addr}` left by an earlier bridge run is not cleared
if that node disappeared while no bridge was running; `node_list` is the authoritative registry.

### Node properties

A node runs an app built on the TOWER Application Framework
([`docs/firmware/taf.md`](../firmware/taf.md)), and the app has a table of **properties**: the
values it reports and the settings it takes, each with a name, a type and an access. The node
says which table it has (the `table` of `nodes/{addr}`), and the bridge publishes the table itself
under [`tables/{fingerprint}`](#tablesfingerprint), so a client needs to know no app in advance.
The TOWER product apps (*The kinds* below) are built into `tower`; the node of any other app **describes
itself**: the bridge asks it for its table once, over the radio, and keeps it. Every property is one
of:

| Access | Published on | Settable with `set` | Meaning |
|--------|--------------|---------------------|---------|
| state | `state/{prop}`, retained | no | Measured or derived by the node (`temperature/system`, `demand`) |
| control | `state/{prop}`, retained | yes | A state the host may set too (`power-relay`, `setpoint`) |
| event | `event/{prop}`, not retained | no | Something happened; the value is its detail (`button`, `motion`) |
| setting | `state/{prop}`, retained | yes | Kept in the node's EEPROM (`heartbeat`, `sensitivity`) |
| local setting | `state/{prop}`, retained | no (USB console only) | A setting a remote change could cut the link with (`band`) |

**Names.** A property's name is one topic level of lowercase letters, digits and `-`
(`report-period`). A state may belong to a **group**, the readings of one quantity from several
sensors: it is then named `group/member` and published two levels deep. The thermometers are
the group `temperature` (`temperature/system`, `temperature/climate`, ...), so the filter
`nodes/+/state/temperature/+` takes every thermometer of every node. A group has no value of
its own (there is no `state/temperature`), and nothing settable and no event is grouped. To
take every state of a node, subscribe to `nodes/{addr}/state/#`: `state/+` leaves the grouped
ones out.

**Values** are JSON as the type says: a boolean (`true`), a number (fixed-point values exact:
`21.5`, `0.3`), or an enumeration's name (`"auto"`; a value outside the names stays a number).

**When values arrive.** A node reports a state when it changes (a temperature, by at least
`report-delta`; it samples every `report-period`; the `climate` kind's other measured values
each have a delta setting of their own), and everything again with each
`heartbeat`, settings included, so a subscriber has the whole picture within one heartbeat.
A value whose sensor was unplugged is no longer sent; its retained topic keeps the last value.
A setting changed on the node's USB console (or by a remote `system settings set`) is reported
at once, with the node's other settings. The values of a node whose table the bridge does not
have yet wait (the newest of each state, up to 64 values) and are published once it has it: after the
node's `NodeInfo`, which the bridge asks for if it has never heard one, and for an app of one's own
after the table has come, a few seconds later (a sleeping node sends it after its next uplink).
After a bridge restart both are known from the start, the one from the gateway's registry, the other
from the bridge's data folder ([the CLI manual](cli.md)). When a board is flashed with another app
(its table changes), the old app's `state` topics are cleared.

#### The kinds

The TOWER product apps. Every kind has the **common** properties, and so has an app of one's own:

| Property | Type | Access | Default | Meaning |
|----------|------|--------|---------|---------|
| `temperature/system` | number °C, 2 decimals | state | | The Core Module's own thermometer. A powered board warms it (0.5 °C above the room on a USB powered bench); a `climate` node with a Climate Module has the room's as `temperature/climate` |
| `heartbeat` | number s, 60..86400 | setting | `900` | Full report period; a sleeping node also takes its downlinks then at the latest |
| `report-period` | number s, 5..86400 | setting | `60` | How often the node samples what it reports |
| `report-delta` | number °C, 0..10, 2 decimals | setting | `0.5` | The temperature change that is news, for each thermometer of the node |
| `led` | bool | setting | `true` | Event feedback on the board LED |
| `band` | `eu868`, `us915` | local setting | `eu868` | The radio band |
| `hold-time` | number ms, 100..10000 | setting | `1000` | How long a press of the Core button is a hold |
| `tilt` | number 0..6 | event | | The board moved: the die face up after it settled (`0`: still moving); at most one a 10 s |
| `accel` | `off`, `low`, `medium`, `high` | setting | `medium` | The tilt threshold (`off` powers the accelerometer down); takes effect at once |
| `button` | `press`, `release`, `click`, `hold` | event | | A gesture of the Core button (each kind only when its setting below is on) |
| `press`, `release`, `click`, `hold` | bool | setting | `false`, `false`, `true`, `true` | Which gestures are reported |
| `click-timeout` | number ms, 50..5000 | setting | `500` | The longest press that is a click |

and its own:

| Kind (firmware) | Class | Property | Type | Access | Default | Meaning |
|-----------------|-------|----------|------|--------|---------|---------|
| `button` (`radio_button`) | sleeping | (the common ones) | | | | |
| `climate` (`radio_climate`) | sleeping | `humidity` | number %, 0..100, 1 decimal | state | | Relative humidity (Climate Module); like every state of this kind, published only while its sensor is fitted |
| | | `illuminance` | number lx, 0..83865.6, 1 decimal | state | | Illuminance (Climate Module) |
| | | `pressure` | number hPa, 200..1100, 1 decimal | state | | Air pressure at the node, not reduced to sea level (Climate Module) |
| | | `co2` | number ppm, 0..10000 | state | | CO2 concentration, filtered and pressure compensated (CO2 Module) |
| | | `humidity-delta` | number %, 0.1..50, 1 decimal | setting | `2.0` | The humidity change that is news |
| | | `illuminance-delta` | number %, 1..100 | setting | `20` | The illuminance change that is news, as a share of the reading (1 lx at the least) |
| | | `pressure-delta` | number hPa, 0.1..100, 1 decimal | setting | `1.0` | The pressure change that is news |
| | | `co2-delta` | number ppm, 1..2000 | setting | `50` | The CO2 change that is news |
| | | `co2-period` | number s, 16..86400 | setting | `300` | The least time between two CO2 measurements (each costs the sensor's lamp pulse); one runs in the first sampling round after it, so `report-period` is the finer limit |
| | | `temperature/climate` | number °C, 2 decimals | state | | The room's temperature: the Climate Module's thermometer (its TMP112; the SHT30 on the second revision), away from the Core Module's own heat |
| | | `temperature/hygrometer` | number °C, 2 decimals | state | | The humidity sensor's own temperature. This and the two below are there to compare and to diagnose; `temperature/climate` is the one to read. Not published where it would be `temperature/climate` again (a second-revision module, whose thermometer is the humidity sensor's) |
| | | `temperature/barometer` | number °C, 2 decimals | state | | The barometer's die temperature |
| | | `temperature/co2` | number °C, 2 decimals | state | | The CO2 sensor's own temperature, at its last measurement |
| `motion` (`radio_motion`) | sleeping | `motion` | number 1..65535 | event | | Motion: `1` when it starts; at the end of a `holdoff` that saw more, their number |
| | | `sensitivity` | `low`, `medium`, `high`, `very-high` | setting | `high` | The PIR detection threshold |
| | | `holdoff` | number s, 1..3600 | setting | `10` | The least time between two events |
| `control` (`radio_control`) | listening | `power-relay` | bool | control | | The Power Module's relay |
| | | `relay-boot` | `off`, `on`, `last` | setting | `off` | Both relays after a power-up |
| | | `strip` | bool | control | | The LED strip on or off |
| | | `effect` | `rainbow`, `palette`, `fire`, `twinkle`, `candle`, `plasma`, `scanner`, `balls`, `meteor`, `sparkle`, `running`, `chase`, `wipe`, `curtain`, `breathe`, `solid`, `sunrise`, `clock` | control | | The strip's effect |
| | | `brightness` | number %, 0..100 | control | | Strip brightness |
| | | `color` | number 0..16777215 (`0xRRGGBB`) | control | | The colour of the effects that take one |
| | | `speed` | number %, 10..1000 | control | | Effect speed |
| | | `signal-relay` | bool | control | | The Relay Module's latching relay; published only while the module is fitted (a `set` without it is not confirmed) |
| `thermostat` (`radio_thermostat`) | sleeping | `setpoint` | number °C, 5..30, 1 decimal | control | | The setpoint in force; a set holds until the program's next switch point (`auto`) or for good (`manual`) |
| | | `mode` | `auto`, `manual`, `off` | control | | `auto` follows the weekly program |
| | | `demand` | bool | state | | The thermostat calls for heat |
| | | `hysteresis` | number °C, 0.1..5, 1 decimal | setting | `0.3` | The demand band, centred on the setpoint |

**Classes.** A **sleeping** node (battery) keeps its radio off between uplinks: a `set` or a
remote shell line waits on the gateway until its next uplink (at the latest its `heartbeat`).
A **listening** node (mains powered) keeps receiving, and the gateway sends it a queued
command at once: a `set` takes effect within about a second, on either band (on US915 the node
follows the gateway's hop schedule and the command goes out in the current hop slot).
A listening node that does not answer is tried again later, longer per miss (up to about a
minute), while the commands for the other nodes go ahead.

**Time.** A kind that schedules by the wall clock (`control`, `thermostat`) asks for the time in
its `NodeInfo` (at boot and every 12 hours); the bridge answers with this host's clock and
UTC offset. Keep the gateway host's clock right (NTP). The answer lapses after 30 s on the
gateway (a time delivered late would set the node's clock back by the delay): a node that
missed it asks again with its next `NodeInfo`.

### `nodes/{addr}/state/{prop}`

Retained, one topic per state, control and setting of the node's table; an **empty payload**
clears it (the node removed, or reflashed with another app). `{prop}` is the property's name:
one level, or two for a grouped state (`state/temperature/system`; *Node properties*, *Names*).

| Field | Type | Meaning |
|-------|------|---------|
| `value` | bool, number or string | The value, as its type says |
| `ts` | number | Unix time of the report, seconds |

```json
{"value":21.5,"ts":1700000000}
```

### `nodes/{addr}/event/{prop}`

Not retained. One per event the node reports.

| Field | Type | Meaning |
|-------|------|---------|
| `value` | bool, number or string | The event's detail (`"click"`, a count) |
| `count` | number | The node's running count of this event since it booted (RAM only: a drop means the node rebooted; a gap means events lost on the air) |
| `counter` | number | The radio frame counter: grows per node, the de-duplication key for QoS 1 redeliveries |
| `ts` | number | Unix time, seconds |

```json
{"value":"click","count":42,"counter":1234,"ts":1700000000}
```

### `nodes/{addr}/set/{prop}`

Published by a client, QoS 1, **never retained** (a retained set would run again on every
reconnect). Sets a control or a setting of the node (`{prop}` is always one level: nothing
settable is grouped); the payload is the value as JSON (`true`,
`21.5`, `"auto"`), an object `{"value": ...}`, or plain text (`on`, `21.5`, `auto`; a whole
number may be written in hex, `0xff8000`). The bridge checks it against the node's table (the
property exists, is settable, the value is in range) and queues it on the gateway; a refused set
is logged by the bridge and goes no further. The gateway holds two commands per node (four in
all), which a sleeping node takes after its next uplink. A set of a property already queued
there replaces it (the older one is dropped from the gateway's queue, also when the newer one
has to wait). Further sets wait in the bridge (one per property, the newest value; logged as
waiting, and counted in the node's `queued`) and follow in the order they were sent as the node
takes the queued ones. A bridge restart loses the ones still waiting there; a dongle reboot loses
none (the bridge queues them again), nor does unplugging it (a set the node took in that moment may
reach it twice), and [`queue_drop`](#queue_drop) drops them all. There is no response topic: the
node's report on `state/{prop}` confirms it (also when the value did not change), when the node
takes it (see *Classes*). Until the bridge has the node's table, it cannot check a set and refuses
it. That is so for a node the bridge has never heard a `NodeInfo` from (paired while no bridge ran),
and for an app of one's own until its table has come: the bridge asks for both, and a sleeping node
answers after its next uplink, up to one `heartbeat` later. Send the set again once the node's `state`
topics appear.

```sh
mosquitto_pub -h 127.0.0.1 -q 1 -t tower/nodes/0x0000ab12/set/setpoint -m 21.5
mosquitto_pub -h 127.0.0.1 -q 1 -t tower/nodes/0x0000cd34/set/effect -m fire
```

`tower nodes set <node> <property> <value>` publishes the same after checking it, and waits for the
report (docs/cli/cli.md).

### `nodes/{addr}/uplink`

Not retained, diagnostic. Every uplink of a registered node as received, before decoding
(including heartbeats and shell reply chunks).

| Field | Type | Meaning |
|-------|------|---------|
| `counter` | number | Radio frame counter |
| `rssi` | number | dBm |
| `lqi` | number | Link quality indicator from the radio |
| `len` | number | Application payload length, bytes |
| `hex` | string | The application payload, lowercase hex (radio schema tag followed by the encoded message) |
| `ts` | number | Unix time, seconds |

```json
{"counter":5,"rssi":-67,"lqi":30,"len":3,"hex":"aabbcc","ts":1700000000}
```

### `nodes/{addr}/key-renewed`

Not retained. The node proved that it holds the new key of a renewal, one asked for with
[`renew_key`](#renew_key) or one the dongle began by itself, as it does when a key is 30 days old
([`docs/firmware/gateway.md`](../firmware/gateway.md), `key-renewal`); the old key is of no use any
more. The node's `renewing` turns `false` right after it.

| Field | Type | Meaning |
|-------|------|---------|
| `ts` | number | Unix time, seconds |

```json
{"ts":1700000000}
```

### `nodes/{addr}/shell/pending`

Retained. A JSON array mirroring the remote shell commands this bridge has accepted for the node
and not finished: queued on the dongle, or delivered and awaiting the node's reply. `[]` when
there are none; cleared (empty payload) when the node is removed. Republished on every change.

| Field | Type | Meaning |
|-------|------|---------|
| `ref` | number | The dongle's queue item id (from 1, per dongle boot): the `ref` of `queue_drop` and the `item` of `radio/tx` |
| `id` | string | The `id` of the shell request |
| `line` | string | The command line |

```json
[{"ref":9,"id":"u-1","line":"led on"}]
```

### `tables/{fingerprint}`

Retained. A property table: what the nodes whose `nodes/{addr}` names this fingerprint report and
take (*Node properties*). Published before the first such `nodes/{addr}`, and again after every broker
(re)connect. Until the bridge has the table of a node (an app of one's own, which it has asked for
it), the node's `table` names a topic that is not there yet. A table never changes: an app with another
table, even by one digit, has another fingerprint. So a client may keep what it has read, and the
bridge clears the topic once no node names it any more.

| Field | Type | Meaning |
|-------|------|---------|
| `name` | string | What its nodes are, in a word; their `kind` |
| `class` | string | `sleeping` or `listening` (*Classes*) |
| `time` | bool | Its nodes ask for the time of day (*Time*) |
| `props` | array of objects | The properties, the common ones first |

Each property:

| Key | Type | Meaning |
|-----|------|---------|
| `id` | number | Its number on the radio, 0 to 255 |
| `name` | string | The `{prop}` of `state/{prop}`, `event/{prop}` and `set/{prop}` |
| `access` | string | `state`, `control`, `event`, `setting` or `local-setting` (the table in *Node properties*) |
| `type` | string | `bool`, `number` or `enum` |
| `unit` | string | Of a number, if it has one: `°C` |
| `min`, `max` | number | Of a number: the least and the greatest value |
| `decimals` | number | Of a number: how many decimals its values have, 0 to 9 |
| `names` | array of strings | Of an enumeration: its values |
| `default` | bool, number or string | Of a setting: the value it has until it is set |

Keys that do not apply are left out. A weather station somebody built, `tables/0xd13b3ae4`:

```json
{"name":"weather","class":"listening","time":false,"props":[{"id":0,"name":"temperature/system","access":"state","type":"number","unit":"°C","min":-40.00,"max":125.00,"decimals":2},{"id":16,"name":"wind","access":"state","type":"number","unit":"m/s","min":0.0,"max":60.0,"decimals":1},{"id":17,"name":"vent","access":"control","type":"enum","names":["closed","half-open","open"]},{"id":18,"name":"gust","access":"event","type":"number","unit":"m/s","min":0.0,"max":60.0,"decimals":1},{"id":19,"name":"mast","access":"setting","type":"number","unit":"m","min":0.0,"max":50.0,"decimals":1,"default":2.5}]}
```

### `radio/rssi`

Not retained, diagnostic. The dongle's ambient channel RSSI, sampled every `stats-period`
(500 ms by default; the `stats_config` RPC overrides it).

| Field | Type | Meaning |
|-------|------|---------|
| `dbm` | number | Ambient RSSI, dBm |
| `channel` | number | Radio channel (on US 915 the hop channel of the sample, `0` to `79`) |
| `ts` | number | Unix time, seconds |

```json
{"dbm":-98,"channel":0,"ts":1700000000}
```

### `radio/rx`

Not retained, diagnostic. One per published uplink.

| Field | Type | Meaning |
|-------|------|---------|
| `src` | string | Sender address, `0x%08x` |
| `rssi` | number | dBm |
| `lqi` | number | Link quality indicator |
| `len` | number | Application payload length, bytes |
| `ts` | number | Unix time, seconds |

```json
{"src":"0x0000ab12","rssi":-67,"lqi":30,"len":3,"ts":1700000000}
```

### `radio/tx`

Not retained, diagnostic. One per gateway transmission attempt.

| Field | Type | Meaning |
|-------|------|---------|
| `dest` | string | Destination node, `0x%08x` |
| `item` | number | Queue item id (the pending `ref`); `0` = not a queue item |
| `outcome` | string | `delivered` (the node acknowledged), `not-delivered` (no acknowledgement after all retransmissions), `busy` (radio busy), `duty-limited` (held back by the duty-cycle limit), `error` (radio or crypto error), `expired` (the item's TTL lapsed before delivery; never sent). A queue item stays queued after `not-delivered`, `busy` or `duty-limited` and is retried on the node's next uplink |
| `ack_rssi` | number or `null` | RSSI of the node's acknowledgement, dBm; `null` without one |
| `ts` | number | Unix time, seconds |

```json
{"dest":"0x0000ab12","item":9,"outcome":"delivered","ack_rssi":-42,"ts":1700000000}
```

## 4. RPC: management requests

### 4.1 Protocol

**Request.** Publish on `gateway/cmd`, QoS 1, **not retained**:

```json
{"id":"3f2b8c1e-4d5a-4b6c-8d7e-9f0a1b2c3d4e","op":"node_list","params":null}
```

| Field | Type | Meaning |
|-------|------|---------|
| `id` | string | Correlation id: 1 to 64 characters of `[A-Za-z0-9_.-]`, fresh for every request (a UUID is ideal) |
| `op` | string | The operation (4.2) |
| `params` | object | The operation's parameters; may be omitted or `null` when it takes none |

**Response.** Published on `gateway/rsp/{id}`, QoS 1, not retained:

| Field | Type | Meaning |
|-------|------|---------|
| `id` | string | The request's `id` |
| `ok` | bool | Success |
| `data` | any | The result, when the op returns one (absent otherwise) |
| `error` | string | Why it failed; present only when `ok` is `false` |

```json
{"id":"u1","ok":true,"data":{"band":0,"channel":0,"gateway":"0x0000ab12"}}
```
```json
{"id":"u1","ok":true}
```
```json
{"id":"u1","ok":false,"error":"not found"}
```

Rules:

- **Subscribe first, once.** Subscribe to `gateway/rsp/+` before publishing and keep that one
  subscription for the session, matching responses by `id` (the same filter carries other
  clients' responses). Do not subscribe per request: on the embedded broker every distinct
  filter costs memory that is never freed.
- **Never retain a request.** A request delivered live runs; a retained copy the broker replays
  later (at the bridge's next subscribe) is ignored and cleared from the broker. A retained
  request therefore runs at most once, and not at all if the bridge was not connected when it
  was published.
- **Request ids.** A request whose `id` breaks the rules is dropped without a response (there
  is no safe topic to answer on). The bridge remembers the last 64 ids (RPC and shell requests
  together) and drops a repeat as a QoS 1 redelivery, also without a response. Payloads over
  4096 bytes, malformed JSON and a request without `id` or `op` are dropped too (the bridge
  logs why).
- **One response.** Every accepted request gets exactly one response (unless the bridge stops
  or its broker link stays down long enough for the response to be shed). A redelivered response
  can arrive twice; keep the first.
- **Timeouts.** The bridge sends management requests to the dongle one at a time, in arrival
  order, and fails one the dongle leaves unanswered after about 8 s with
  `device did not answer (timeout)`. Wait at least 10 s for an ordinary op (the `tower` CLI waits
  10 s, `--timeout`), and the window plus 20 s for `node_add_ota`. No response at all means the
  bridge is not running against this broker and prefix (check `gateway/status`).
- **Node parameters.** Where an op takes `addr` for an existing node, it accepts the canonical
  address or the node's current name (exact match); `node_add` takes the address only.

Errors common to the ops (all but the last come from requests that reach the dongle):

| `error` | Cause |
|---------|-------|
| `gateway serial link is down` | The bridge has lost the dongle (`gateway/status` is `degraded`); answered at once |
| `device did not answer (timeout)` | The dongle did not answer in time; it may have done what it was asked |
| `the gateway restarted before it answered` | The dongle restarted with the request in it, or with the queue the request was about; it may have done what it was asked |
| `operation not supported by this device` | The dongle refused the op (e.g. no hardware TRNG for pairing) |
| `invalid argument` | The dongle refused an argument |
| `not found` | No such node or queue item on the dongle |
| `capacity exhausted` | Registry full (16 nodes), or the downlink queue full |
| `busy (conflicting operation in flight)` | E.g. a pairing window is already open on the dongle |
| `device storage error` | The dongle's EEPROM write failed, or its registry belongs to another firmware build |
| `unknown op "<op>"` | The `op` is not one of 4.2 |

### 4.2 Operations

| `op` | `params` | `data` on success |
|------|----------|-------------------|
| [`describe`](#describe) | none | `{band, channel, gateway}` |
| [`node_list`](#node_list) | none | array of [Node](#nodesaddr) |
| [`node_add`](#node_add) (secret) | `addr`, `key`, `name`?, `sleeping`?, `tx_floor`?, `rx_floor`? | `{replaced}`, whether the node was registered before |
| [`node_add_ota`](#node_add_ota) | `window`? | `{joined}`, the address or `null` |
| [`pairing_cancel`](#pairing_cancel) | none | none |
| [`node_rename`](#node_rename) | `addr`, `name` | none |
| [`node_remove`](#node_remove) | `addr` | none |
| [`reveal_key`](#reveal_key) (secret) | `addr` | `{addr, key, rx_floor, tx_floor}` |
| [`renew_key`](#renew_key) | `addr` | none |
| [`queue_list`](#queue_list) | `addr`? | array of `{addr, age, ref, ttl}` |
| [`queue_drop`](#queue_drop) | `addr`, `ref`? | none |
| [`stats_config`](#stats_config) | `period_ms`? | none |
| [`reboot`](#reboot) | none | none |

#### `describe`

The gateway's network parameters. No params.

| `data` field | Meaning |
|--------------|---------|
| `gateway` | The dongle's radio address |
| `band` | `0` = EU 868 MHz, `1` = US 915 MHz |
| `channel` | Radio channel, `0` to `2` (the `channel` setting; on US 915, band `1`, the gateway hops over 80 channels and it is not used) |

```json
{"id":"u-d","op":"describe"}
```
```json
{"id":"u-d","ok":true,"data":{"band":0,"channel":0,"gateway":"0x0000ab12"}}
```

#### `node_list`

The registry, read from the dongle. No params. `data` is an array of [Node](#nodesaddr)
objects; the call also refreshes every retained `nodes/{addr}`. An answer that lost a chunk on
the serial link is not used: the RPC fails with `the device's answer arrived incomplete (a chunk
was lost)` and the bridge lists the registry again by itself.

```json
{"id":"u-l","op":"node_list"}
```
```json
{"id":"u-l","ok":true,"data":[{"addr":"0x0000ab12","kind":"button","last_seen":3,"name":"kitchen","queued":0,"renewing":false,"rssi":-60,"sleeping":true,"table":"0x1234abcd","unnamed":false,"uplinks":5}]}
```

#### `node_add`

**Carries key material.** Registers a node with a key: a key the caller minted and installed on
the node itself (what `tower nodes add --port` does over the node's USB cable), or a key moved
from another gateway with its counter floors (section 4.3). OTA pairing does not use it. An
already registered address is **overwritten** (a re-provision): the node keeps its name unless the
request gives another, and the answer says `replaced`: if the key then does not reach the node, a
`node_remove` would remove a node that was there before.

| Param | Type | Default | Meaning |
|-------|------|---------|---------|
| `addr` | string | required | The node's address, `0x%08x` (not a name) |
| `key` | string | required | The AES-128 key, 32 hex digits |
| `name` | string | `""` | Friendly name; empty = the one it has, or unnamed (auto-named on the first heartbeat) |
| `sleeping` | bool | `true` | The node sleeps between uplinks |
| `tx_floor` | number | `0` | The exporting gateway's `tx_floor` (a moved key); `0` for a fresh key |
| `rx_floor` | number | `0` | The exporting gateway's `rx_floor`; `0` for a fresh key |

Validation errors: `node_add needs addr + key (hex)`;
`node_add: tx_floor / rx_floor must be u32 numbers` (a floor that is not an integer in
`0..=4294967295`; `null` counts as `0`); the name rules of [`node_rename`](#node_rename). The
dongle answers `invalid argument` for the reserved addresses `0x00000000` and `0xffffffff`, its
own address, or `tx_floor` `4294967295` (a key whose counter history is unknown cannot move:
re-pair that node), `capacity exhausted` when 16 nodes are registered, and
`device storage error` when the raised counter floor or the record cannot be stored.

```json
{"id":"u-a","op":"node_add","params":{"addr":"0x0000ab12","key":"0123456789abcdef0001020304050607","name":"kitchen","tx_floor":3073,"rx_floor":42}}
```
```json
{"id":"u-a","ok":true,"data":{"replaced":false}}
```

#### `node_add_ota`

Opens the gateway's over-the-air pairing window; see section 6 for the whole flow. The response
is **delayed** until the window resolves.

| Param | Type | Default | Meaning |
|-------|------|---------|---------|
| `window` | number | `60` | Window length in seconds, clamped to `1..=600` (a value that is not a non-negative integer means the default) |

| Outcome | Response |
|---------|----------|
| A node joined | `ok: true`, `data: {"joined": "<addr>"}` |
| The window expired, or `pairing_cancel` closed it | `ok: true`, `data: {"joined": null}` (not an error) |
| No answer within the window plus 15 s | `ok: false`, `device did not answer (timeout)` (a join reported later still appears on `gateway/pairing`) |
| The dongle restarted, and the window closed with that | `ok: false`, `the gateway restarted before it answered`, at once |

Errors: `a pairing window is already open` (this bridge has one open), `the cancelled pairing
window has not closed yet; try again` (after a `pairing_cancel`, until the dongle answered the
cancelled window), and from the dongle
`busy (conflicting operation in flight)`, `capacity exhausted` (registry full),
`operation not supported by this device` (no hardware TRNG), `device storage error` (a
registry written by another firmware build).

```json
{"id":"u-ota","op":"node_add_ota","params":{"window":60}}
```
```json
{"id":"u-ota","ok":true,"data":{"joined":"0x0000cd34"}}
```

#### `reboot`

Reboots the gateway in hardware: the bridge pulses the dongle's reset line through the serial
port it holds (the Radio Dongle's USB-UART bridge drives the chip's reset, as `tower reset`
does), so it also recovers a gateway whose firmware is wedged. No params, no `data`; the answer
comes at once, before the reboot. When the dongle is back, `gateway/status` carries its new
`session_id` and the bridge resyncs as after any reboot: the commands queued on the gateway are lost
(each remote shell request answers with an error, to be sent again by its client), the sets among
them are queued again by the bridge, the registry is read again. Refused with
`serial link down` while the bridge has no serial link. `tower net reboot` sends it and waits for
the new session.

```json
{"id":"u-r","op":"reboot"}
```
```json
{"id":"u-r","ok":true}
```

#### `pairing_cancel`

Closes an open pairing window. No params, no `data`. A pending `node_add_ota` then answers
`{"joined": null}` and `gateway/pairing` returns to `{"state":"idle"}`. Harmless without an
open window.

```json
{"id":"u-c","op":"pairing_cancel"}
```
```json
{"id":"u-c","ok":true}
```

#### `node_rename`

| Param | Type | Meaning |
|-------|------|---------|
| `addr` | string | The node (address or current name) |
| `name` | string | The new name |

Name rules (also for `node_add`): stored in Unicode NFC, without the blanks around it; 1 to 16 bytes of UTF-8 (`name is
empty`, `name is <n> bytes, at most 16 (a letter such as č or ů takes 2)`), printable, without
control or bidirectional override characters
(`name must be printable text (no control characters)`), not shaped like an address
(`name must not look like a node address (0xHHHHHHHH)`), and unique
(`name "<name>" is already used by <addr>`), also when only case or Unicode form would differ
(`name "<name>" is too close to "<other>" of <addr> (only case or Unicode form differs)`). Other errors: `unknown node` (also for a node the
bridge has not listed yet, e.g. before its startup listing landed), `missing name`, and the
dongle's `not found`. Renaming clears `unnamed`.

```json
{"id":"u-r","op":"node_rename","params":{"addr":"0x0000ab12","name":"kitchen"}}
```
```json
{"id":"u-r","ok":true}
```

#### `node_remove`

Unpairs a node: the dongle forgets its key and drops its queued downlinks. The bridge clears
the retained `nodes/{addr}`, its `nodes/{addr}/state/...` and `nodes/{addr}/shell/pending`
(empty payloads), and every pending shell command of the node ends with the error
`node removed`. The same happens when a listing shows a node gone (e.g. a removal whose answer
was lost). A removed node can pair again (section 6). Errors: `unknown node`, `not found`.

```json
{"id":"u-rm","op":"node_remove","params":{"addr":"kitchen"}}
```
```json
{"id":"u-rm","ok":true}
```

#### `reveal_key`

**Returns key material.** The only path that ever discloses a stored node key: the key with the
two counter floors that must travel with it (section 4.3).

| Param | Type | Meaning |
|-------|------|---------|
| `addr` | string | The node (address or current name) |

| `data` field | Meaning |
|--------------|---------|
| `addr` | The node |
| `key` | The AES-128 key, 32 lowercase hex digits |
| `tx_floor` | The gateway's TX counter floor: above every counter it has sent under any key; `4294967295` = its history is unknown and the key cannot move |
| `rx_floor` | The highest counter the gateway accepted from this node (`0` if never heard) |

Errors: `unknown node`, `not found`, `busy (conflicting operation in flight)` while the key is
being replaced ([`renew_key`](#renew_key)): the node may hold the old key or the new one.

```json
{"id":"u-k","op":"reveal_key","params":{"addr":"0x0000ab12"}}
```
```json
{"id":"u-k","ok":true,"data":{"addr":"0x0000ab12","key":"0123456789abcdef0001020304050607","rx_floor":42,"tx_floor":3073}}
```

#### `renew_key`

Replaces a node's key over the air, without pairing it again: the two ends agree on a new one
under the old one ([`docs/firmware/radio.md`](../firmware/radio.md), *Key renewal*). Whoever got
hold of the old key can no longer read the node or speak for it.

| Param | Type | Meaning |
|-------|------|---------|
| `addr` | string | The node (address or current name) |

`ok` says that the dongle will ask the node, not that the key is new. A listening node is asked at
once, a sleeping one after its next uplink, and one that is away when it is back; the dongle asks
again, less and less often, until the exchange is done. The node's [`renewing`](#nodesaddr) is
`true` until then, and the end is a message on [`nodes/{addr}/key-renewed`](#nodesaddrkey-renewed).
The dongle keeps its list in RAM: when it restarts, a request whose exchange has not begun is lost
(`renewing` turns `false` without that message), so ask again. An exchange that has begun goes on.
The node works all the time, its commands and reports pass as before. Errors: `unknown node`,
`not found`.

```json
{"id":"u-n","op":"renew_key","params":{"addr":"kitchen"}}
```
```json
{"id":"u-n","ok":true}
```

#### `queue_list`

The dongle's downlink queue (the items it still holds for delivery).

| Param | Type | Default | Meaning |
|-------|------|---------|---------|
| `addr` | string | all nodes | One node (address or current name); one that names no node is refused (`unknown node`) |

Each element: `addr` (the node), `ref` (the item id), `age` (seconds since it was queued),
`ttl` (its lifetime, seconds).

```json
{"id":"u-q","op":"queue_list"}
```
```json
{"id":"u-q","ok":true,"data":[{"addr":"0x0000ab12","age":12,"ref":9,"ttl":3600}]}
```

#### `queue_drop`

Drops queued downlinks of one node.

| Param | Type | Default | Meaning |
|-------|------|---------|---------|
| `addr` | string | required | The node (address or current name) |
| `ref` | number | the whole queue | One item, `1..=65535` (from `shell/pending` or `queue_list`) |

The remote shell commands it removes end at once with the error `dequeued` and leave
`shell/pending`. Without `ref`, every not yet delivered command of the node goes, the sets that
wait in the bridge for a place in the gateway's queue among them. A `ref` that
was already delivered is no longer on the dongle (the RPC answers `not found`), but the bridge
stops waiting for its reply. Errors: `unknown node`, `ref must be a queue item id (1..=65535)`,
`not found` (nothing matched on the dongle, and no set waited in the bridge). After a drop the dongle never answered, the bridge
reconciles the queue and drops the item if it is still there.

```json
{"id":"u-qd","op":"queue_drop","params":{"addr":"0x0000ab12","ref":9}}
```
```json
{"id":"u-qd","ok":true}
```

#### `stats_config`

Sets the dongle's ambient RSSI sampling period (the `radio/rssi` cadence). It overrides the
dongle's `stats-period` setting (500 ms by default) in RAM only, until the dongle reboots.

| Param | Type | Default | Meaning |
|-------|------|---------|---------|
| `period_ms` | number | `500` (the dongle's default) | Milliseconds, capped at `60000`; `0` stops sampling |

```json
{"id":"u-s","op":"stats_config","params":{"period_ms":5000}}
```
```json
{"id":"u-s","ok":true}
```

### 4.3 Key material and counter floors

`reveal_key` answers and `node_add` requests carry a node's AES-128 key in clear JSON. Treat
them as secrets: every subscriber of `gateway/rsp/+` sees a `reveal_key` answer and every
subscriber of `gateway/cmd` sees a `node_add` request, so use them only over loopback or TLS,
keep those topics away from untrusted clients (broker ACLs), and never log the payloads. (The
bridge's own TUI redacts them.)

The floors exist because the radio's AES-CCM nonce is built from the sender's address and its
frame counter, and the counter belongs to the device, not to the key. If a key moves to a
gateway whose counter restarted (a replacement dongle at the old address, or the same dongle
after its store was wiped), that gateway would repeat nonces the key has already used, which
breaks CCM silently. So a moved key carries two floors, and `node_add` hands them to the new
gateway: it first raises its own TX counter to `tx_floor`, durably, then stores the key and
starts the node's replay window at `rx_floor`, so frames recorded earlier cannot be replayed
into it. A freshly minted key carries `0` for both. The floors are a **snapshot**: read them
with `reveal_key` right before the move and let the old gateway send nothing more; a key read
earlier (a backup), or one with `tx_floor` `4294967295`, cannot safely move to a gateway at the
old address: re-pair those nodes instead. Details: [`docs/firmware/radio.md`](../firmware/radio.md)
(*Network layer*, "A key's counter history moves with the key") and
[`security-model.md`](../security-model.md) (4.1 and residual risk 10).

## 5. Remote shell

A remote shell line runs in the node's shell (the same commands as its USB console) when the
node next talks to the gateway: a sleeping node only listens right after one of its own
uplinks, so the line waits in the dongle's downlink queue until then.

**1. Subscribe** to `nodes/{addr}/shell/rsp` (and, if you want the queue state,
`nodes/{addr}/shell/pending`) before sending.

**2. Request.** Publish on `nodes/{addr}/shell/req`, QoS 1, **not retained**. The bridge
accepts the address in either case (`0x0000ab12` or `0X0000AB12`), but always answers on the
lowercase topic (`nodes/0x0000ab12/shell/rsp`), so subscribe there:

| Field | Type | Default | Meaning |
|-------|------|---------|---------|
| `id` | string | required | Correlation id, the same rules as an RPC `id` (4.1) and the same duplicate memory |
| `line` | string | required | The command line, at most 56 bytes (the radio MTU) |
| `ttl` | number | `0` | Queue lifetime in seconds, `1..=65535`; `0` or absent = 3600 (one hour) |

```json
{"id":"8b0f2c9a-1d2e-4c3b-9a8f-7e6d5c4b3a21","line":"system settings set report-period=30","ttl":1800}
```

**3. Queued.** The bridge checks the node and the line and enqueues it on the dongle. Success
publishes no response; instead `shell/pending` gains an entry (`{ref, id, line}`) and
`nodes/{addr}` shows the new `queued` count. A refusal ends the dialog at once with a terminal
response (below).

**4. Delivered.** On the node's next confirmed uplink (a button event, a temperature report,
or its `NodeInfo` heartbeat, at least every `heartbeat` seconds, 900 by default) the dongle's
acknowledgement tells the node to listen and the dongle sends the line; `radio/tx` reports the
outcome with `item` = `ref`. The queue delivers one item per uplink cycle; it holds 4 items in
all and 2 per node, in RAM, so a dongle reboot loses it.

**5. Response.** The node runs the line and streams its reply as chunks, each published on
`nodes/{addr}/shell/rsp`:

| Field | Type | Meaning |
|-------|------|---------|
| `id` | string | The request's `id` (match it: other clients' dialogs with the node share the topic) |
| `chunk` | number | Chunk index, from `0` |
| `text` | string | This chunk's output (at most 56 bytes); concatenate the chunks in order |
| `done` | bool | The last message of the dialog |
| `result` | number | The shell result, authoritative only when `done`: `0` ok, `1` not found, `2` bad argument, `3` storage error, `5` denied (a console-only command, refused over the radio); with `error` (a failure the bridge reports), `1` |
| `truncated` | bool | A chunk was lost on the air (a gap in `chunk`): the output is incomplete. Sticky for the rest of the dialog |
| `error` | string | Present only on a terminal failure reported by the bridge instead of a node reply; `text` is then empty |

```json
{"id":"abc","chunk":0,"text":"ok","done":true,"result":0,"truncated":false}
```

When `done` arrives the entry leaves `shell/pending`.

Every accepted request ends with exactly one message carrying `done: true`, either the node's
last chunk or one of these terminal errors:

| `error` | When |
|---------|------|
| `unknown node` | The node is not registered |
| `line too long for the radio MTU (max 56 bytes)` | `line` over 56 bytes |
| a dongle error, e.g. `capacity exhausted` | The dongle refused the enqueue (queue full); `result` is `1`, the reason is in `error` |
| `not queued: gateway serial link is down` / `not queued: device did not answer (timeout)` | The enqueue never reached the dongle or was not answered |
| `queue TTL expired without a confirmed delivery` | No delivery to the node was acknowledged within `ttl` (it did not wake, or only the ACK of a delivery was lost, in which case it may have run the command) |
| `queue TTL elapsed with no delivery report from the gateway` | Backstop, `ttl` plus 30 s without any report |
| `delivered but no reply from the node` | Delivered, then no reply chunk for 30 s (each chunk restarts the wait) |
| `gateway rebooted; command lost` | The dongle rebooted; its queue is gone (send the line again) |
| `no longer queued on the gateway (lost while the host link was down)` | Found missing after the serial link came back |
| `dequeued` | Dropped with `queue_drop` |
| `node removed` | The node was removed |

```json
{"id":"8b0f2c9a-1d2e-4c3b-9a8f-7e6d5c4b3a21","chunk":0,"text":"","done":true,"result":1,"truncated":false,"error":"queue TTL expired without a confirmed delivery"}
```

A request whose `id` is invalid or repeated, that does not parse (e.g. a `ttl` over 65535), or
whose topic does not hold an address (`0x` or `0X` and exactly 8 hex digits, in either case)
gets no response. Remote commands that would orphan a node (`system eeprom wipe`, changing its
address setting) are refused with `result` `5`; `system reboot` works. The queue may deliver a
line more than once; the node recognizes a re-delivery and does not run it again.

## 6. Pairing over MQTT

OTA pairing adds a new node with an X25519 key agreement: no key travels, and a listener learns
nothing. It does not detect an active attacker during the window; where that matters, pair over
the node's USB cable instead (`tower nodes add --port`, or `node_add` with a key of your own;
[security-model.md](../security-model.md), section 4.2).

1. Subscribe to `gateway/pairing` and `gateway/rsp/+`.
2. Send `node_add_ota` with the window you need (default 60 s, at most 600 s) and wait up to the
   window plus 20 s for the response. `gateway/pairing` turns to `{"state":"open","remaining":N}`
   and counts down every second.
3. Put the node in join mode: hold its Core button for 5 s, until the LED blinks fast
   (docs/firmware/taf.md). The same for a node whose gateway forgot it or is gone; one whose old
   gateway still answers is removed there first, or paired with its power-up gesture. OTA pairing
   never re-keys an address the gateway still has registered, so `node_remove` it here first;
   `gateway/pairing` names such a node in `refused`.
4. On a join, `gateway/pairing` becomes `{"state":"idle","joined":"0x0000cd34"}`
   and the RPC answers `{"joined":"0x0000cd34"}`. The node then appears on
   `nodes/{addr}` (`unnamed`), and the bridge names it `button:0` (or the next free index)
   when its first heartbeat arrives, a few seconds later. Rename it with `node_rename`.
5. If no node joined, `gateway/pairing` returns to `{"state":"idle"}` and the RPC answers
   `{"joined":null}`. `pairing_cancel` ends the window early the same way.

**Late joins.** The dongle can commit a join a few seconds after the window (an EEPROM
compaction during the registry write); the bridge waits the window plus 15 s. If the dongle
reports a join even later, after `node_add_ota` already answered with a timeout error, the
node is registered all the same and the join is published on `gateway/pairing` with `joined`.
A robust integration therefore watches `gateway/pairing` for `joined` rather than
relying on the RPC answer alone.

## 7. Worked examples

The examples use the default prefix and the embedded broker on loopback; for TLS add the flags
from section 1 (`-h <name> -p 8883 --cafile ca.pem -u <user> -P <password>`) to every command.

**Watch everything:**

```sh
mosquitto_sub -h 127.0.0.1 -t 'tower/#' -v
```

**Check the gateway and the schema** (the retained status arrives at once):

```sh
mosquitto_sub -h 127.0.0.1 -t tower/gateway/status -C 1 -W 5
# {"state":"online","schema":8,"gateway":"0x0000ab12",...}
```

**Every thermometer of every node** (the group `temperature`; retained, so the latest values
arrive at once), and every state of one node:

```sh
mosquitto_sub -h 127.0.0.1 -t 'tower/nodes/+/state/temperature/+' -v
# tower/nodes/0x0000ab12/state/temperature/system {"value":21.5,"ts":1700000000}
# tower/nodes/0x0000cd34/state/temperature/climate {"value":20.68,"ts":1700000003}
mosquitto_sub -h 127.0.0.1 -t 'tower/nodes/0x0000cd34/state/#' -v
```

Without an MQTT client at hand, `tower nodes values <node>` and `tower nodes watch` read the same
topics (docs/cli/cli.md).

**An RPC** (subscribe first, then publish the request; the response topic ends with the id):

```sh
id=$(uuidgen)
mosquitto_sub -h 127.0.0.1 -q 1 -t 'tower/gateway/rsp/+' -v -C 1 -W 15 &
sleep 0.5
mosquitto_pub -h 127.0.0.1 -q 1 -t tower/gateway/cmd \
  -m "{\"id\":\"$id\",\"op\":\"node_list\"}"
wait
# tower/gateway/rsp/<id> {"id":"<id>","ok":true,"data":[{"addr":"0x0000ab12",...}]}
```

With other clients active, read more than one message (`-C`) and pick the one with your `id`.

**A remote shell command** (the reply arrives when the node next wakes; Ctrl-C ends the
subscriber here and in the next example):

```sh
node=0x0000ab12
id=$(uuidgen)
mosquitto_sub -h 127.0.0.1 -q 1 -v \
  -t "tower/nodes/$node/shell/rsp" -t "tower/nodes/$node/shell/pending" &
sleep 0.5
mosquitto_pub -h 127.0.0.1 -q 1 -t "tower/nodes/$node/shell/req" \
  -m "{\"id\":\"$id\",\"line\":\"system settings set report-period=30\"}"
# tower/nodes/0x0000ab12/shell/pending [{"ref":3,"id":"<id>","line":"system settings set report-period=30"}]
# ... the node wakes ...
# tower/nodes/0x0000ab12/shell/rsp {"id":"<id>","chunk":0,"text":"...","done":true,"result":0,"truncated":false}
# tower/nodes/0x0000ab12/shell/pending []
```

**Pair a node over the air:**

```sh
mosquitto_sub -h 127.0.0.1 -q 1 -v -t tower/gateway/pairing -t 'tower/gateway/rsp/+' &
sleep 0.5
mosquitto_pub -h 127.0.0.1 -q 1 -t tower/gateway/cmd \
  -m "{\"id\":\"$(uuidgen)\",\"op\":\"node_add_ota\",\"params\":{\"window\":60}}"
# tower/gateway/pairing {"state":"open","remaining":60}
# ... hold the node's button ...
# tower/gateway/pairing {"state":"idle","joined":"0x0000cd34"}
# tower/gateway/rsp/<id> {"id":"<id>","ok":true,"data":{"joined":"0x0000cd34"}}
```

**Over TLS with a login** (the embedded broker served with `--broker 0.0.0.0:8883
--broker-tls-identity broker.p12` and a login):

```sh
mosquitto_pub -h gateway.local -p 8883 --cafile ca.pem -u ops -P "$TOWER_MQTT_PASSWORD" \
  -q 1 -t tower/gateway/cmd -m "{\"id\":\"$(uuidgen)\",\"op\":\"describe\"}"
```

**Home Assistant** (a temperature sensor, unavailable unless the gateway is online):

```yaml
mqtt:
  sensor:
    - name: "Kitchen temperature"
      state_topic: "tower/nodes/0x0000ab12/state/temperature/system"
      value_template: "{{ value_json.value }}"
      unit_of_measurement: "°C"
      device_class: temperature
      availability:
        - topic: "tower/gateway/status"
          value_template: "{{ 'online' if value_json.state == 'online' else 'offline' }}"
```

**Node-RED**: an *mqtt in* node on `tower/nodes/+/event/#` with QoS 1 and a parsed JSON output
gives one message per event; the node address is the third topic level with the default prefix
(`msg.topic.split("/")[2]`), and `msg.payload.counter` de-duplicates redeliveries.
