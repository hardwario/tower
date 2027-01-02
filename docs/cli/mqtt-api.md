# TOWER gateway: the MQTT API

`tower gateway` bridges a Radio Dongle running the `radio_gateway` firmware to MQTT. Its
topic tree is the public API of a TOWER radio network: telemetry and node state flow out of it,
management requests and remote shell lines flow into it. This page is the reference for
integrators (Node-RED, Home Assistant, custom backends) who talk to the gateway over a broker
and never read its source. The `tower nodes` and `tower gateway status` commands are clients of
exactly this API.

For the product (the button node, the Radio Dongle, pairing, the downlink queue) see
[`docs/firmware/gateway.md`](../firmware/gateway.md); for running the bridge and its
flags see the [CLI manual](cli.md) (*Gateway & MQTT bridge*); for the threat model
see [`security-model.md`](../security-model.md).

## 1. Overview

**The words.** The **dongle** is the Radio Dongle with the gateway's firmware; the **bridge** is
the program beside it (`tower gateway`, or TOWER Playground); the two together are the **gateway**.
A **node** is a battery or mains powered device paired with it. What a node sends is an **uplink**;
its **heartbeat** is the full report it sends at the latest every `heartbeat` seconds, and its
**description** (`NodeInfo`) the message in which it says which app it runs: at its start, when the
bridge asks, and every 12 hours if it needs the time of day.

**What is published.** The bridge mirrors the dongle's node registry into retained topics,
decodes every uplink of a registered node into its **properties** (retained states and settings,
events), publishes the gateway's health, statistics and pairing state, streams radio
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
(`gateway/status`, `gateway/stats`, `gateway/pairing`, every `nodes/{addr}` with its `queue` and its
`state/{prop}` and `setting/{prop}` values, the `tables/{fingerprint}`). When the broker is slow or
unreachable the bridge drops radio diagnostics first and keeps state and events (the oldest held
events are shed only after a long outage).
An event or an answer the broker had not acknowledged when the connection broke is published again
on the next one, so it may come twice but does not get lost.

**The embedded broker** speaks MQTT 3.1.1 and 5. It keeps everything in memory: a restarted bridge
publishes its retained topics again. At most 2000 messages wait for one client (then the oldest are
dropped), which is more than all that a network of 16 nodes retains (some 25 topics a node), so one
subscription to `tower/#` brings every value that is there, at any QoS. A new message reaches a client once,
however many of its subscriptions match; an external broker may send a copy for each. It takes packets of up to 64 KiB,
64 connections, 128 sessions and 10,000 retained messages. A client that publishes to something that is no
topic (with a wildcard, or empty) is disconnected. An external broker has limits of its own (Mosquitto
queues 1000 messages per client, its `max_queued_messages`).

**Last will.** The bridge connects with a last will on `gateway/status`: retained, QoS 1,
payload `{"state":"offline","schema":9}`. The broker publishes it when the bridge's connection
drops (the process is killed, or its link stays silent for one and a half keep-alive
periods; the bridge uses 15 s), and the bridge publishes the same when it is stopped, so a subscriber
sees a dead gateway without timing anything itself. A bridge that is stopped also answers what still
waits for it, with `gateway_offline`. The embedded broker of `tower gateway` goes away with the process,
so there the last will matters on an external broker only.

**Another gateway on the same broker.** In TOWER Playground the broker outlives one bridge: when another
Radio Dongle is chosen, or another prefix, the bridge stops and a new one starts while the clients stay
connected. The one that stops takes its retained topics back first, with empty payloads
(`gateway/stats`, `gateway/pairing`, everything under each `nodes/{addr}`, the
`tables/{fingerprint}`), and then publishes `offline` on `gateway/status`. The next one comes `online`
there, perhaps with another `addr` and other nodes.

**Schema version.** `gateway/status` carries `schema`, the version of this whole topic and
payload tree, currently **9**. It is bumped with any change a subscriber would notice: a topic
or key renamed, removed or retyped. Additions (a new key, a new topic) do not bump it, so ignore
keys you do not know. A client reads the retained `gateway/status` (the last will carries
`schema` too) and, if `schema` is not the version it was written for, refuses to interpret the
tree: stop, report it and update the integration (or the gateway host). There is no negotiation
and no compatibility mode; `tower gateway status` exits 125 on a mismatch. `schema` is unrelated to
the serial and radio schema tags shown in `wire`.

**Conventions.** Every payload is UTF-8 JSON except the empty payload that clears a retained
topic, and they all follow the same rules:

- A node or the gateway is its `addr`, a signal strength is `rssi` (dBm), a place in the gateway's
  queue is a `ref`, whatever the message.
- `ts` is Unix time in seconds from the bridge host's clock, and so is `last_seen`. Every other time
  is a duration in seconds, unless the name ends in `_ms`.
- What the bridge does not know is `null`, never a zero or an empty text. A key that is left out does
  not apply.
- A word this API defines (a state, a class, an error code, an `op`) is written `snake_case`; a topic
  and a property's name with `-`.
- Key order inside an object is not significant.

Use a unique MQTT client id; the bridge connects as `tower-gateway-0x<addr>` and the `tower` CLI as
`tower-<random>`.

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

The embedded broker listens on TCP, with TLS or without (no WebSocket listener). With an **external
broker**, its own authentication and ACLs apply; the bridge logs in with `--mqtt-user` / `TOWER_MQTT_PASSWORD` and uses TLS with `mqtts://`
(`--mqtt-ca` adds a private CA, `--mqtt-client-identity` presents a client certificate). Anyone
who can publish on `gateway/cmd` or `nodes/+/shell/req` controls the network, and anyone who can
subscribe to `gateway/rsp/+` or `gateway/cmd` can see node keys (section 4.4), so restrict those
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
| `gateway/stats` | gateway | yes (empty = stopped) | [Stats](#gatewaystats) |
| `gateway/pairing` | gateway | yes (empty = stopped) | [Pairing](#gatewaypairing) |
| `gateway/cmd` | client | **never** | [RPC request](#41-protocol) |
| `gateway/rsp/{id}` | gateway | no | [RPC response](#41-protocol) |
| `nodes/{addr}` | gateway | yes (empty = removed) | [Node](#nodesaddr) |
| `nodes/{addr}/state/{prop}` | gateway | yes (empty = gone) | [A state or a control](#nodesaddrstateprop) |
| `nodes/{addr}/setting/{prop}` | gateway | yes (empty = gone) | [A setting](#nodesaddrsettingprop) |
| `nodes/{addr}/event/{prop}` | gateway | no | [An event](#nodesaddreventprop) |
| `nodes/{addr}/set/{prop}` | client | **never** | [Set a control or a setting](#nodesaddrsetprop) |
| `nodes/{addr}/rejected/{prop}` | gateway | no | [A set that will not happen](#nodesaddrrejectedprop) |
| `nodes/{addr}/queue` | gateway | yes (empty = removed) | [What is on its way to the node](#nodesaddrqueue) |
| `nodes/{addr}/uplink` | gateway | no | [Raw uplink](#nodesaddruplink) (diagnostic) |
| `nodes/{addr}/key-renewed` | gateway | no | [Key renewed](#nodesaddrkey-renewed) |
| `nodes/{addr}/shell/req` | client | **never** | [Shell request](#5-remote-shell) |
| `nodes/{addr}/shell/rsp` | gateway | no | [Shell response chunk](#5-remote-shell) |
| `tables/{fingerprint}` | gateway | yes (empty = no node has it) | [Property table](#tablesfingerprint) |
| `radio/rssi` | gateway | no | [Ambient RSSI](#radiorssi) (diagnostic) |
| `radio/tx` | gateway | no | [Transmit outcome](#radiotx) (diagnostic) |

The diagnostics (`radio/*`, `nodes/{addr}/uplink`) are high-rate and worthless once stale: they
are dropped first under broker back-pressure and not sent at all while the broker link is down.

## 3. Payloads published by the gateway

### `gateway/status`

Retained. Published when the bridge connects to the broker, when the serial link to the dongle
goes up or down, and when the dongle restarts or answers an identity probe.

| Field | Type | Meaning |
|-------|------|---------|
| `state` | string | `online` (the bridge has its dongle), `degraded` (the bridge runs without its dongle: nothing new arrives and requests fail at once), `offline` (the last will: the bridge is gone) |
| `schema` | number | Version of this API (section 1), currently `9` |
| `addr` | string | The dongle's radio address, `0x%08x` |
| `firmware` | string | Firmware name the dongle reports (`radio_gateway`) |
| `firmware_version` | string | Its version, e.g. `1.2.0` |
| `session_id` | number or `null` | The dongle's console session id from the last start the bridge saw; `null` until it has seen one (the one at attach is consumed by the startup probe). A change means the dongle restarted and the commands in its queue were lost |
| `wire` | string | The bridge's serial and radio schema tags, `console 0xXXXX radio 0xXXXX` (diagnostic; firmware and `tower` from the same checkout show the same tags) |
| `serial_port` | string | Serial port the bridge uses; after a reconnect, the port the dongle came back on (the bridge follows it by its USB serial number, never another device under the old name) |

```json
{"state":"online","schema":9,"addr":"0x0000ab12","firmware":"radio_gateway","firmware_version":"1.2.0","session_id":7,"wire":"console 0x1234 radio 0xabcd","serial_port":"/dev/ttyACM0"}
```

The last will carries only two keys, so parse every other field as optional:

```json
{"state":"offline","schema":9}
```

### `gateway/stats`

Retained, refreshed every 10 s, on every (re)connect, and when a registry refresh finds another
number of nodes. Counters are the bridge process's, not
the dongle's.

| Field | Type | Meaning |
|-------|------|---------|
| `uptime` | number | Seconds since the bridge started |
| `nodes` | number | Registered nodes |
| `uplinks` | number | Uplinks published since the bridge started |
| `queued` | number | Commands the nodes have not taken yet: the sum of the `queued` of every `nodes/{addr}` |
| `rssi` | number or `null` | The last sample of the ambient RSSI, dBm; `null` before the first |
| `channel` | number or `null` | Radio channel of that sample (on US 915 the hop channel, `0` to `79`); `null` before the first |

```json
{"uptime":3600,"nodes":2,"uplinks":42,"queued":1,"rssi":-98,"channel":3}
```
```json
{"uptime":3600,"nodes":2,"uplinks":42,"queued":1,"rssi":null,"channel":null}
```

### `gateway/pairing`

Retained. The pairing window (section 6). Published on every change, every second while a
window is open, and on every (re)connect.

| Field | Type | Meaning |
|-------|------|---------|
| `state` | string | `open` (a window is open) or `idle` |
| `remaining` | number | Seconds until the window closes; only while `open` (it can sit at `0` for up to 15 s while the dongle finishes the window) |
| `joined` | string | Address of the node that joined; present only on the `idle` message that ends a window with a join (or reports a late join) |
| `refused` | string | Address of a node that asked to join in this window and is registered already (the last of several); only while `open`. It gets no answer: [`node_remove`](#node_remove) it first |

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
removed. Published with every uplink of the node, when something in it changes (a command queued or
taken, its health, a rename), on registry refreshes (bridge start, `node_list`, a pairing, a dongle
restart, a serial reconnect), and on every broker (re)connect. The same object is an element of the
`node_list` answer.

| Field | Type | Meaning |
|-------|------|---------|
| `addr` | string | The node's radio address, `0x%08x` |
| `name` | string or `null` | Friendly name, at most 16 bytes; `null` until it has one. The bridge gives a new node one on its first description, `<kind>:<n>` (e.g. `button:0`; the kind clipped so the name fits 16 bytes, e.g. `greenhouse-mon:0` for a `radio_greenhouse_monitor`) |
| `kind` | string or `null` | What the node is, in a word: the `kind` of its property table (`button`). Until the bridge has the table, the one in the node's firmware name (`radio_button` is a `button`); `null` until it has heard either |
| `table` | string or `null` | The fingerprint of the node's property table, `0x%08x`: the `{fingerprint}` of [`tables/{fingerprint}`](#tablesfingerprint). `null` until the bridge first hears the node's description (and from a value that says the board was flashed with another app, until the next description), and for firmware without a table. The bridge keeps it in the gateway's registry, so after a bridge restart (also on another host or with another broker) it is known from the start |
| `class` | string | `sleeping` or `listening` (*Classes*) |
| `last_seen` | number or `null` | Unix time of the node's last uplink; `null` = not heard since the dongle started |
| `health` | string | How the node keeps up with its `heartbeat`: `good` (heard within the last two), `late` (silent for more than two), `lost` (silent for more than four: out of range or out of power), `unknown` (not heard since the dongle started). Until the bridge has the node's `heartbeat`, it takes the default, 900 s |
| `rssi` | number or `null` | RSSI of the last uplink, dBm; `null` = none yet |
| `uplinks` | number | Uplinks since the dongle started |
| `queued` | number | Commands the node has not taken yet. What they are is on [`nodes/{addr}/queue`](#nodesaddrqueue) |
| `renewing` | bool | The node's key is being replaced: asked for with [`node_key_renew`](#node_key_renew) and not finished. A renewal the dongle begins by itself shows at its end only ([`key-renewed`](#nodesaddrkey-renewed)) |

```json
{"addr":"0x0000ab12","name":"kitchen","kind":"button","table":"0x1234abcd","class":"sleeping","last_seen":1700000000,"health":"good","rssi":-67,"uplinks":12,"queued":1,"renewing":false}
```
```json
{"addr":"0x0000cd34","name":null,"kind":null,"table":null,"class":"sleeping","last_seen":null,"health":"unknown","rssi":null,"uplinks":0,"queued":0,"renewing":false}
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
| `state` | `state/{prop}`, retained | no | Measured or derived by the node (`temperature/system`, `demand`) |
| `control` | `state/{prop}`, retained | yes | A state the host may set too (`power-relay`, `setpoint`) |
| `event` | `event/{prop}`, not retained | no | Something happened; the value is its detail (`button`, `motion`) |
| `setting` | `setting/{prop}`, retained | yes | How the node works; kept in its EEPROM (`heartbeat`, `motion-sensitivity`) |
| `local_setting` | `setting/{prop}`, retained | no (USB console only) | A setting a remote change could cut the link with (`band`) |

**Names.** A property's name is one topic level of lowercase letters, digits and `-`
(`sample-period`). A state may belong to a **group**, the readings of one quantity from several
sensors: it is then named `group/member` and published two levels deep. The thermometers are
the group `temperature` (`temperature/system`, `temperature/climate`, ...), so the filter
`nodes/+/state/temperature/+` takes every thermometer of every node. A group has no value of
its own (there is no `state/temperature`), and nothing settable and no event is grouped. To
take every state of a node, subscribe to `nodes/{addr}/state/#`: `state/+` leaves the grouped
ones out. Its settings are all on `nodes/{addr}/setting/+`.

**Values** are JSON as the type says: a boolean (`true`), a number (fixed-point values exact:
`21.5`, `0.3`), an enumeration's name (`"auto"`; a value outside the names stays a number), or a
colour (`"#ff8000"`, red, green and blue).

**When values arrive.** A node reports a state when it changes (a temperature, by at least
`temperature-delta`; it samples every `sample-period`; the `climate` kind's other measured values
each have a delta setting of their own), and everything again with each
`heartbeat`, settings included, so a subscriber has the whole picture within one heartbeat. A bridge that
has just started does not wait for it: a node whose first word is not its heartbeat is asked for everything
(`describe` on [`nodes/{addr}/queue`](#nodesaddrqueue)), one node at a time.
A value whose sensor was unplugged is no longer sent; its retained topic keeps the last value.
A setting changed on the node's USB console (or by a remote `system settings set`) is reported
at once, with the node's other settings. The values of a node whose table the bridge does not
have yet wait (the newest of each state, up to 64 values) and are published once it has it: after the
node's description, which the bridge asks for if it has never heard one, and for an app of one's own
after the table has come, a few seconds later (a sleeping node sends it after its next uplink).
After a bridge restart both are known from the start, the one from the gateway's registry, the other
from the bridge's data folder ([the CLI manual](cli.md)). When a board is flashed with another app
(its table changes), the old app's `state` and `setting` topics are cleared.

#### The kinds

The TOWER product apps. Every kind has the **common** properties, and so has an app of one's own:

| Property | Type | Access | Default | Meaning |
|----------|------|--------|---------|---------|
| `temperature/system` | number °C, 2 decimals | state | | The Core Module's own thermometer. A powered board warms it (0.5 °C above the room on a USB powered bench); a `climate` node with a Climate Module has the room's as `temperature/climate` |
| `heartbeat` | number s, 60..86400 | setting | `900` | Full report period; a sleeping node also takes its commands then at the latest |
| `sample-period` | number s, 5..86400 | setting | `60` | How often the node samples what it reports |
| `temperature-delta` | number °C, 0..10, 2 decimals | setting | `0.5` | The temperature change that is news, for each thermometer of the node |
| `led` | bool | setting | `true` | Event feedback on the board LED |
| `band` | `eu868`, `us915` | local_setting | `eu868` | The radio band |
| `hold-time` | number ms, 100..10000 | setting | `1000` | How long a press of the Core button is a hold |
| `tilt` | number 0..6 | event | | The board moved: the die face up after it settled (`0`: still moving); at most one a 10 s |
| `tilt-sensitivity` | `off`, `low`, `medium`, `high` | setting | `medium` | The tilt threshold (`off` powers the accelerometer down); takes effect at once |
| `button` | `press`, `release`, `click`, `hold` | event | | A gesture of the Core button (each kind only when its setting below is on) |
| `report-press`, `report-release`, `report-click`, `report-hold` | bool | setting | `false`, `false`, `true`, `true` | Which gestures are reported |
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
| | | `co2-period` | number s, 16..86400 | setting | `300` | The least time between two CO2 measurements (each costs the sensor's lamp pulse); one runs in the first sampling round after it, so `sample-period` is the finer limit |
| | | `temperature/climate` | number °C, 2 decimals | state | | The room's temperature: the Climate Module's thermometer (its TMP112; the SHT30 on the second revision), away from the Core Module's own heat |
| | | `temperature/hygrometer` | number °C, 2 decimals | state | | The humidity sensor's own temperature. This and the two below are there to compare and to diagnose; `temperature/climate` is the one to read. Not published where it would be `temperature/climate` again (a second-revision module, whose thermometer is the humidity sensor's) |
| | | `temperature/barometer` | number °C, 2 decimals | state | | The barometer's die temperature |
| | | `temperature/co2` | number °C, 2 decimals | state | | The CO2 sensor's own temperature, at its last measurement |
| | | `tvoc` | number ppb, 0..60000 | state | | The total of volatile organic compounds over the cleanest air of the past hours, compensated with the humidity (VOC-LP Tag); measured every 30 s, reported with the round. A tag that was without power needs hours to settle |
| | | `tvoc-delta` | number ppb, 1..10000 | setting | `50` | The TVOC change that is news |
| `motion` (`radio_motion`) | sleeping | `motion` | number 1..65535 | event | | Motion: `1` when it starts; at the end of a `motion-holdoff` that saw more, their number |
| | | `motion-sensitivity` | `low`, `medium`, `high`, `very-high` | setting | `high` | The PIR detection threshold |
| | | `motion-holdoff` | number s, 1..3600 | setting | `10` | The least time between two events |
| | | `vibration` | number m/s², 0..35, 2 decimals | state | | How strongly the board shakes: the root mean square of the acceleration without gravity, over a third of a second. Measured with every round and as soon as a movement raised a `tilt`; of the measurements in a round the strongest stays. No PIR Module is needed for it. Peaks above about 1 g are cut off |
| | | `vibration-delta` | number m/s², 0.01..35, 2 decimals | setting | `0.2` | The vibration change that is news |
| `sensor` (`radio_sensor`) | sleeping | `input-a` | `off`, `pulse`, `contact`, `flood` | setting | `off` | What is on the Sensor Module's terminal A. Its states below are published only while it is set so |
| | | `input-b` | `one-wire`, `pulse`, `contact`, `flood` | setting | `one-wire` | What is on terminal B. On a Sensor Module R1.0 `one-wire` needs `input-a` to be `off`: terminal A supplies it |
| | | `debounce` | number ms, 1..1000 | setting | `20` | How long a pulse or a contact has to hold, and the line between two pulses |
| | | `count-a` | number, 0..2147483647 | control | | The pulses counted on terminal A (`pulse`); published with the round. Set it to what the meter shows, and it goes on from there. Kept over a restart but for the last 5 minutes |
| | | `count-b` | number, 0..2147483647 | control | | The same of terminal B |
| | | `contact-a` | `closed`, `open` | state | | The contact on terminal A (`contact`), as it changes, every 2 s at the most |
| | | `contact-b` | `closed`, `open` | state | | The same of terminal B |
| | | `flood-a` | bool | state | | `true`: water at the detector on terminal A (`flood`), or its cable is cut; looked at every 5 s |
| | | `flood-b` | bool | state | | The same of terminal B |
| | | `moisture` | number %, 0..100, 1 decimal | state | | The Soil Sensor's reading on the way from `moisture-dry` to `moisture-wet` |
| | | `moisture-raw` | number, 0..16383 | state | | The reading itself, to calibrate with |
| | | `moisture-dry` | number, 0..16383 | setting | `6500` | The reading that is 0 %: take it in dry soil, as it differs from sensor to sensor |
| | | `moisture-wet` | number, 0..16383 | setting | `13000` | The reading that is 100 %: take it in wet soil |
| | | `moisture-delta` | number %, 0.1..50, 1 decimal | setting | `2` | The moisture change that is news |
| | | `temperature/soil` | number °C, 2 decimals | state | | The Soil Sensor's thermometer |
| | | `temperature/probe-1` | number °C, 2 decimals | state | | The first DS18B20 thermometer on terminal B, in the order of their serial numbers at the node's start. Below -40 °C nothing is published |
| | | `temperature/probe-2` | number °C, 2 decimals | state | | The second one |
| | | `temperature/probe-3` | number °C, 2 decimals | state | | The third one |
| `actuator` (`radio_actuator`) | listening | `power-relay` | bool | control | | The Power Module's relay |
| | | `relay-boot` | `off`, `on`, `last` | setting | `off` | Both relays after a power-up |
| | | `strip` | bool | control | | The LED strip on or off |
| | | `strip-effect` | `rainbow`, `palette`, `fire`, `twinkle`, `candle`, `plasma`, `scanner`, `balls`, `meteor`, `sparkle`, `running`, `chase`, `wipe`, `curtain`, `breathe`, `solid`, `sunrise`, `clock` | control | | The strip's effect |
| | | `strip-brightness` | number %, 0..100 | control | | Strip brightness |
| | | `strip-color` | color | control | | The colour of the effects that take one |
| | | `strip-speed` | number %, 10..1000 | control | | Effect speed |
| | | `signal-relay` | bool | control | | The Relay Module's latching relay; published only while the module is fitted (a `set` without it changes nothing, and no report confirms it) |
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

**Time.** A kind that schedules by the wall clock (`actuator`, `thermostat`) asks for the time in
its description (at its start and every 12 hours); the bridge answers with this host's clock and
UTC offset. Keep the gateway host's clock right (NTP). The answer lapses after 30 s on the
gateway (a time delivered late would set the node's clock back by the delay): a node that
missed it asks again with its next description.

### `nodes/{addr}/state/{prop}`

Retained, one topic per state and control of the node's table; an **empty payload**
clears it (the node removed, or reflashed with another app). `{prop}` is the property's name:
one level, or two for a grouped state (`state/temperature/system`; *Node properties*, *Names*).

| Field | Type | Meaning |
|-------|------|---------|
| `value` | bool, number or string | The value, as its type says |
| `ts` | number | Unix time of the report, seconds |

```json
{"value":21.5,"ts":1700000000}
```

### `nodes/{addr}/setting/{prop}`

Retained, one topic per setting of the node's table (the local ones too); cleared like a state.

| Field | Type | Meaning |
|-------|------|---------|
| `value` | bool, number or string | The value, as its type says |
| `ts` | number | Unix time of the report, seconds |

```json
{"value":900,"ts":1700000000}
```

### `nodes/{addr}/event/{prop}`

Not retained. One per event the node reports.

| Field | Type | Meaning |
|-------|------|---------|
| `value` | bool, number or string | The event's detail (`"click"`, a count) |
| `count` | number | The node's running count of this event since it started (RAM only: a drop means the node restarted; a gap means events lost on the air) |
| `counter` | number | The radio frame counter: grows per node, the de-duplication key for QoS 1 redeliveries |
| `ts` | number | Unix time, seconds |

```json
{"value":"click","count":42,"counter":1234,"ts":1700000000}
```

### `nodes/{addr}/set/{prop}`

Published by a client, QoS 1, **never retained** (a retained set would run again on every
reconnect). Sets a control or a setting of the node (`{prop}` is always one level: nothing
settable is grouped); the payload is the value as JSON (`true`,
`21.5`, `"auto"`, `"#ff8000"`), an object `{"value": ...}`, or plain text (`on`, `21.5`, `auto`,
`#ff8000`).

Every set ends in one of two messages (or in a newer set of the same property, whose fate is told):

- the node's report on `state/{prop}` or `setting/{prop}`: it has the value (also when the value did
  not change);
- [`rejected/{prop}`](#nodesaddrrejectedprop): it will not get it, and why.

When the report comes depends on the node (*Classes*): a listening one answers within about a second,
a sleeping one after its next uplink, at the latest its `heartbeat`. Until then the command is on
[`nodes/{addr}/queue`](#nodesaddrqueue).

The bridge checks a set against the node's table (the property exists, is settable, the value is in
range) and queues it on the gateway, which holds two commands per node and four in all. A set of a
property already queued there replaces it. Further sets wait in the bridge (one per property, the
newest value) and follow in the order they were sent as the node takes the queued ones. A set waits for as
long as the node may come back: when the hour that the gateway keeps it is up, the bridge queues it again,
until the node's `health` is `lost`. A bridge
restart loses the ones still waiting there; a dongle restart loses none (the bridge queues them
again), nor does unplugging it (a set the node took in that moment may reach it twice).

Until the bridge has the node's table, it cannot check a set and rejects it with `not_ready`. That is
so for a node the bridge has never heard a description from (paired while no bridge ran), and for an
app of one's own until its table has come: the bridge asks for both, and a sleeping node answers after
its next uplink, up to one `heartbeat` later. Send the set again once the node's `state` topics appear.

```sh
mosquitto_pub -h 127.0.0.1 -q 1 -t tower/nodes/0x0000ab12/set/setpoint -m 21.5
mosquitto_pub -h 127.0.0.1 -q 1 -t tower/nodes/0x0000cd34/set/strip-effect -m fire
```

`tower nodes set <node> <property> <value>` publishes the same after checking it, and waits for the
report (docs/cli/cli.md).

### `nodes/{addr}/rejected/{prop}`

Not retained. A set of `{prop}` will not reach the node: refused at once, or given up later (the node
is lost, somebody took the set out of the queue, the node was removed). A set that a newer one of
the same property replaces is not rejected: the newer one's fate is told.

| Field | Type | Meaning |
|-------|------|---------|
| `value` | any | The value that was asked for |
| `error` | object | `code` and `message`: why (section 4.2) |
| `ts` | number | Unix time, seconds |

```json
{"value":101,"error":{"code":"bad_argument","message":"\"101\" is not a valid value"},"ts":1700000000}
```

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
[`node_key_renew`](#node_key_renew) or one the dongle began by itself, as it does when a key is
30 days old ([`docs/firmware/gateway.md`](../firmware/gateway.md), `key-renewal`); the old key is of no
use any more. The node's `renewing` turns `false` right after it.

| Field | Type | Meaning |
|-------|------|---------|
| `ts` | number | Unix time, seconds |

```json
{"ts":1700000000}
```

### `nodes/{addr}/queue`

Retained. What is on its way to the node: an array of the commands it has not taken yet, and of the
shell lines whose reply is not here yet, in the order they go out. `[]` when there are none; cleared
(empty payload) when the node is removed. Published on every change.

| Field | Type | Meaning |
|-------|------|---------|
| `ref` | number or `null` | Its place in the gateway's queue: the `ref` of [`queue_drop`](#queue_drop) and of `radio/tx`. `null` while it waits in the bridge |
| `state` | string | `waiting` (in the bridge, until the gateway has room), `queued` (on the gateway, until the node takes it), `delivered` (a shell line: the node has it, its reply is not here yet) |
| `kind` | string | `set`, `shell`, or a command of the bridge's own: `time` (the time of day the node asked for), `describe` (the node is asked to say what it is, and all its values) |
| `prop` | string | Of a `set`: the property |
| `value` | bool, number or string | Of a `set`: its value |
| `id` | string | Of a `shell`: the `id` of its request |
| `line` | string | Of a `shell`: the command line |

```json
[{"ref":9,"state":"queued","kind":"set","prop":"setpoint","value":21.5},{"ref":10,"state":"delivered","kind":"shell","id":"u-1","line":"led on"},{"ref":null,"state":"waiting","kind":"set","prop":"heartbeat","value":600}]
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
| `kind` | string | What its nodes are, in a word |
| `class` | string | `sleeping` or `listening` (*Classes*) |
| `time` | bool | Its nodes ask for the time of day (*Time*) |
| `props` | array of objects | The properties, the common ones first |

Each property:

| Key | Type | Meaning |
|-----|------|---------|
| `id` | number | Its number on the radio, 0 to 255 |
| `name` | string | The `{prop}` of the topics |
| `access` | string | `state`, `control`, `event`, `setting` or `local_setting` (the table in *Node properties*) |
| `type` | string | `bool`, `number`, `enum` or `color` |
| `unit` | string | Of a number, if it has one: `°C` |
| `min`, `max` | number | Of a number: the least and the greatest value |
| `decimals` | number | Of a number: how many decimals its values have, 0 to 9 |
| `names` | array of strings | Of an enumeration: its values |
| `default` | bool, number or string | Of a setting: the value it has until it is set |

Keys that do not apply are left out. A weather station somebody built, `tables/0x8731f2f1`:

```json
{"kind":"weather","class":"listening","time":false,"props":[{"id":0,"name":"temperature/system","access":"state","type":"number","unit":"°C","min":-40.00,"max":125.00,"decimals":2},{"id":16,"name":"wind","access":"state","type":"number","unit":"m/s","min":0.0,"max":60.0,"decimals":1},{"id":17,"name":"vent","access":"control","type":"enum","names":["closed","half-open","open"]},{"id":18,"name":"gust","access":"event","type":"number","unit":"m/s","min":0.0,"max":60.0,"decimals":1},{"id":19,"name":"mast","access":"setting","type":"number","unit":"m","min":0.0,"max":50.0,"decimals":1,"default":2.5}]}
```

### `radio/rssi`

Not retained, diagnostic. The dongle's ambient RSSI, sampled every `rssi-period`
(500 ms by default; the `rssi_config` RPC overrides it).

| Field | Type | Meaning |
|-------|------|---------|
| `rssi` | number | Ambient RSSI, dBm |
| `channel` | number | Radio channel (on US 915 the hop channel of the sample, `0` to `79`) |
| `ts` | number | Unix time, seconds |

```json
{"rssi":-98,"channel":0,"ts":1700000000}
```

### `radio/tx`

Not retained, diagnostic. One per transmission of the gateway.

| Field | Type | Meaning |
|-------|------|---------|
| `addr` | string | The node it was sent to |
| `ref` | number or `null` | The command's place in the queue (the `ref` of `nodes/{addr}/queue`); `null` = not a command (the radio's own traffic) |
| `outcome` | string | `delivered` (the node acknowledged), `not_delivered` (no acknowledgement after all retransmissions), `busy` (radio busy), `duty_limited` (held back by the duty-cycle limit), `error` (radio or crypto error), `expired` (its time in the queue was up; never sent). A command stays queued after `not_delivered`, `busy` or `duty_limited` and is sent again after the node's next uplink |
| `ack_rssi` | number or `null` | RSSI of the node's acknowledgement, dBm; `null` without one |
| `ts` | number | Unix time, seconds |

```json
{"addr":"0x0000ab12","ref":9,"outcome":"delivered","ack_rssi":-42,"ts":1700000000}
```

## 4. RPC: management requests

### 4.1 Protocol

**Request.** Publish on `gateway/cmd`, QoS 1, **not retained**:

```json
{"id":"3f2b8c1e-4d5a-4b6c-8d7e-9f0a1b2c3d4e","op":"node_list"}
```

| Field | Type | Meaning |
|-------|------|---------|
| `id` | string | Correlation id: 1 to 64 characters of `[A-Za-z0-9_.-]`, fresh for every request (a UUID is ideal) |
| `op` | string | The operation (4.3) |
| `params` | object | The operation's parameters; absent, `null` and `{}` are the same: none |

**Response.** Published on `gateway/rsp/{id}`, QoS 1, not retained:

| Field | Type | Meaning |
|-------|------|---------|
| `id` | string | The request's `id` |
| `ok` | bool | It was done |
| `result` | any | What it returned; absent where the operation returns nothing |
| `error` | object | Why not: `code` and `message` (4.2). Present exactly when `ok` is `false` |

```json
{"id":"u1","ok":true,"result":{"addr":"0x0000ab12","band":"eu868","channel":0}}
```
```json
{"id":"u1","ok":true}
```
```json
{"id":"u1","ok":false,"error":{"code":"unknown_node","message":"no such node on this gateway"}}
```

Rules:

- **Subscribe first, once.** Subscribe to `gateway/rsp/+` before publishing and keep that one
  subscription for the session, matching responses by `id` (the same filter carries other
  clients' responses). A subscription per request costs two more messages each, and one made after the
  request may miss its response.
- **Never retain a request.** A request delivered live runs; a retained copy the broker replays
  later (at the bridge's next subscribe) is ignored and cleared from the broker. A retained
  request therefore runs at most once, and not at all if the bridge was not connected when it
  was published.
- **Request ids.** A request whose `id` breaks the rules is dropped without a response (there
  is no safe topic to answer on). The bridge remembers the last 64 ids (RPC and shell requests
  together) and drops a repeat as a QoS 1 redelivery, also without a response. Payloads over
  4096 bytes, malformed JSON and a request without `id` or `op` are dropped too (the bridge
  logs why).
- **Parameters are checked.** A parameter that is missing, of another type, out of its range or not
  one of the operation's is refused with `bad_argument`, never guessed.
- **One response.** Every accepted request gets exactly one response (unless the bridge stops
  or its broker link stays down long enough for the response to be shed). A redelivered response
  can arrive twice; keep the first.
- **Timeouts.** The bridge sends management requests to the dongle one at a time, in arrival
  order, and fails one the dongle leaves unanswered after about 8 s with `no_answer`. Wait at least
  10 s for an ordinary operation (the `tower` CLI waits 10 s), and the window plus 20 s
  for `pairing_open`. No response at all means the bridge is not running against this broker and
  prefix (check `gateway/status`).
- **Node parameters.** Where an operation takes `addr` for an existing node, it accepts the address
  or the node's current name (exact match); `node_add` takes the address only.

### 4.2 Errors

An `error` is the same object in an RPC response, at the end of a remote shell dialog (section 5) and
in a rejected set ([`rejected/{prop}`](#nodesaddrrejectedprop)):

| Key | Type | Meaning |
|-----|------|---------|
| `code` | string | What to branch on: one of the table below |
| `message` | string | One sentence for a person, in English. Its wording may change |

The codes, and where each can come: in an RPC response, a shell dialog, a rejected set. Treat one you
do not know as a failure.

| Code | RPC | Shell | Set | Meaning |
|------|-----|-------|-----|---------|
| `unknown_op` | yes | | | The `op` is not one of 4.3 |
| `bad_argument` | yes | yes | yes | A parameter, a value or an argument that is missing, malformed or out of its range |
| `unknown_node` | yes | yes | yes | No such node in the gateway's registry |
| `not_found` | yes | yes | yes | No such queue item (RPC), no such command on the node (shell), no such property (set) |
| `denied` | | yes | yes | The shell command runs on the USB console only; the property is not one to set, or only there |
| `too_long` | | yes | | The line does not fit a radio frame |
| `full` | yes | yes | yes | The registry has its 16 nodes; the gateway's queue has no room for a shell line; too many sets wait for the node |
| `busy` | yes | yes | | Something that excludes it is under way: a pairing window is open, a key is being replaced, the node is in the middle of another command |
| `not_ready` | | | yes | The bridge does not know the node's properties yet; it has asked for them |
| `unsupported` | yes | | | The dongle does not do this (e.g. no hardware random generator for a pairing) |
| `storage` | yes | yes | | The dongle's memory, or the node's, did not take it; or the dongle's registry belongs to another firmware build |
| `failed` | | yes | | The node ran the command, and it failed for a reason of its own |
| `gateway_offline` | yes | yes | yes | The bridge has no dongle (`gateway/status` is `degraded`), answered at once; or it stopped |
| `gateway_restarted` | yes | yes | | The dongle restarted in the middle of it, or with the command in its queue. An RPC may have been done all the same |
| `no_answer` | yes | yes | | No answer in time, from the dongle, or from the node to a delivered line; it may have been done all the same |
| `incomplete` | yes | | | A part of the dongle's answer was lost on the serial link |
| `expired` | | yes | yes | Its time in the gateway's queue was up without a confirmed delivery (a set: and the node is lost) |
| `lost` | | yes | | After the serial link was down the command is not in the gateway's queue any more, and nothing tells what became of it |
| `dequeued` | | yes | yes | Taken out of the queue ([`queue_drop`](#queue_drop)) |
| `node_gone` | | yes | yes | The node was removed, or runs another app now |

### 4.3 Operations

| `op` | `params` | `result` |
|------|----------|----------|
| [`describe`](#describe) | none | `{addr, band, channel}` |
| [`reboot`](#reboot) | none | none |
| [`rssi_config`](#rssi_config) | `period_ms` | none |
| [`node_list`](#node_list) | none | array of [Node](#nodesaddr) |
| [`node_add`](#node_add) (secret) | `addr`, `key`, `name`?, `class`?, `tx_floor`, `rx_floor` | `{replaced}`, whether the node was registered before |
| [`node_rename`](#node_rename) | `addr`, `name` | none |
| [`node_remove`](#node_remove) | `addr` | none |
| [`node_key_reveal`](#node_key_reveal) (secret) | `addr` | `{addr, key, tx_floor, rx_floor}` |
| [`node_key_renew`](#node_key_renew) | `addr` | none |
| [`pairing_open`](#pairing_open) | `window`? | `{joined}`, the address or `null` |
| [`pairing_cancel`](#pairing_cancel) | none | none |
| [`queue_list`](#queue_list) | `addr`? | array of `{addr, ref, age, ttl}` |
| [`queue_drop`](#queue_drop) | `addr`, `ref`? | none |

Any of them can fail with `bad_argument`, `gateway_offline`, `gateway_restarted` and `no_answer`; the
other codes are named with each.

#### `describe`

The gateway's network. No params.

| `result` field | Meaning |
|----------------|---------|
| `addr` | The dongle's radio address |
| `band` | `eu868` or `us915` |
| `channel` | Radio channel, `0` to `2` (the `channel` setting; on US 915 the gateway hops over 80 channels and it is not used) |

```json
{"id":"u-d","op":"describe"}
```
```json
{"id":"u-d","ok":true,"result":{"addr":"0x0000ab12","band":"eu868","channel":0}}
```

#### `reboot`

Restarts the dongle in hardware: the bridge pulses its reset line through the serial
port it holds (the Radio Dongle's USB-UART bridge drives the chip's reset, as `tower reset`
does), so it also recovers a dongle whose firmware is wedged. No params, no result; the answer
comes at once, before the restart. When the dongle is back, `gateway/status` carries its new
`session_id` and the bridge reads the registry again. The commands queued on the gateway are lost:
each remote shell line answers `gateway_restarted`, to be sent again by its client; the sets are
queued again by the bridge. `tower gateway reboot` sends it and waits for the new session.

```json
{"id":"u-r","op":"reboot"}
```
```json
{"id":"u-r","ok":true}
```

#### `rssi_config`

How often the dongle samples the ambient RSSI ([`radio/rssi`](#radiorssi)). It overrides the
dongle's `rssi-period` setting (500 ms by default) until the dongle restarts.

| Param | Type | Default | Meaning |
|-------|------|---------|---------|
| `period_ms` | number | required | Milliseconds, at most `60000`; `0` stops the sampling |

```json
{"id":"u-s","op":"rssi_config","params":{"period_ms":5000}}
```
```json
{"id":"u-s","ok":true}
```

#### `node_list`

The registry, read from the dongle. No params. The result is an array of [Node](#nodesaddr)
objects; the call also refreshes every retained `nodes/{addr}`. An answer that lost a part on
the serial link is not used: the request fails with `incomplete` and the bridge lists the registry
again by itself.

```json
{"id":"u-l","op":"node_list"}
```
```json
{"id":"u-l","ok":true,"result":[{"addr":"0x0000ab12","name":"kitchen","kind":"button","table":"0x1234abcd","class":"sleeping","last_seen":1700000000,"health":"good","rssi":-60,"uplinks":5,"queued":0,"renewing":false}]}
```

#### `node_add`

**Carries key material.** Registers a node with a key that is on it already: one the caller minted
and installed (what `tower nodes add --cable` does over the node's USB cable), or a key moved
from another gateway with its counter floors (section 4.4). Pairing over the air does not use it. An
already registered address is **overwritten**: the node keeps its name unless the
request gives another, and the answer says `replaced`: if the key then does not reach the node, a
`node_remove` would remove a node that was there before.

| Param | Type | Default | Meaning |
|-------|------|---------|---------|
| `addr` | string | required | The node's address, `0x%08x` (not a name) |
| `key` | string | required | The AES-128 key, 32 hex digits |
| `name` | string | the one it has | Friendly name (the rules of [`node_rename`](#node_rename)); a new node without one gets it on its first description |
| `class` | string | `"sleeping"` | `sleeping` or `listening`; the node's first description corrects it |
| `tx_floor` | number | required | `0` for a fresh key; of a moved one, the `tx_floor` its old gateway gave |
| `rx_floor` | number | required | `0` for a fresh key; of a moved one, the `rx_floor` its old gateway gave |

Both floors are required: a moved key registered without them would repeat its nonces.
`bad_argument` also for the reserved addresses `0x00000000` and `0xffffffff`, the gateway's own, and a
`tx_floor` of `4294967295` (a key whose counter history is unknown cannot move: pair that node
again). `full` when 16 nodes are registered, `storage` when the floor or the record cannot be stored.

```json
{"id":"u-a","op":"node_add","params":{"addr":"0x0000ab12","key":"0123456789abcdef0001020304050607","name":"kitchen","tx_floor":3073,"rx_floor":42}}
```
```json
{"id":"u-a","ok":true,"result":{"replaced":false}}
```

#### `node_rename`

| Param | Type | Default | Meaning |
|-------|------|---------|---------|
| `addr` | string | required | The node (address or current name) |
| `name` | string | required | The new name |

A name is stored in Unicode NFC, without the blanks around it: 1 to 16 bytes of UTF-8 (a letter such
as č or ů takes 2), printable, without control or bidirectional override characters, not shaped like
an address, and unique on the gateway, also when only case or Unicode form would differ. Anything else
is a `bad_argument` whose message says which rule. `unknown_node` also for a node the bridge has not
listed yet (right after its start).

```json
{"id":"u-n","op":"node_rename","params":{"addr":"0x0000ab12","name":"kitchen"}}
```
```json
{"id":"u-n","ok":true}
```

#### `node_remove`

| Param | Type | Default | Meaning |
|-------|------|---------|---------|
| `addr` | string | required | The node (address or current name) |

Unpairs a node: the dongle forgets its key and drops its queued commands. The bridge clears every
retained topic of the node (`nodes/{addr}`, its states, its settings, its `queue`), and every command
on its way to it ends with `node_gone`, shell lines and sets. The same happens when a listing shows a
node gone (e.g. a removal whose answer was lost). A removed node can pair again (section 6). Errors:
`unknown_node`, `storage`.

```json
{"id":"u-rm","op":"node_remove","params":{"addr":"kitchen"}}
```
```json
{"id":"u-rm","ok":true}
```

#### `node_key_reveal`

**Returns key material.** The only path that ever discloses a stored node key: the key with the
two counter floors that must travel with it (section 4.4).

| Param | Type | Default | Meaning |
|-------|------|---------|---------|
| `addr` | string | required | The node (address or current name) |

| `result` field | Meaning |
|----------------|---------|
| `addr` | The node |
| `key` | The AES-128 key, 32 lowercase hex digits |
| `tx_floor` | The gateway's TX counter floor: above every counter it has sent under any key; `4294967295` = its history is unknown and the key cannot move |
| `rx_floor` | The highest counter the gateway accepted from this node (`0` if never heard) |

Errors: `unknown_node`, `busy` while the key is being replaced ([`node_key_renew`](#node_key_renew)):
the node may hold the old key or the new one.

```json
{"id":"u-k","op":"node_key_reveal","params":{"addr":"0x0000ab12"}}
```
```json
{"id":"u-k","ok":true,"result":{"addr":"0x0000ab12","key":"0123456789abcdef0001020304050607","tx_floor":3073,"rx_floor":42}}
```

#### `node_key_renew`

Replaces a node's key over the air, without pairing it again: the two ends agree on a new one
under the old one ([`docs/firmware/radio.md`](../firmware/radio.md), *Key renewal*). Whoever got
hold of the old key can no longer read the node or speak for it.

| Param | Type | Default | Meaning |
|-------|------|---------|---------|
| `addr` | string | required | The node (address or current name) |

`ok` says that the dongle will ask the node, not that the key is new. A listening node is asked at
once, a sleeping one after its next uplink, and one that is away when it is back; the dongle asks
again, less and less often, until the exchange is done. The node's [`renewing`](#nodesaddr) is
`true` until then, and the end is a message on [`nodes/{addr}/key-renewed`](#nodesaddrkey-renewed).
The dongle keeps its list in RAM: when it restarts, a request whose exchange has not begun is lost
(`renewing` turns `false` without that message), so ask again. An exchange that has begun goes on.
The node works all the time, its commands and reports pass as before. Errors: `unknown_node`.

```json
{"id":"u-w","op":"node_key_renew","params":{"addr":"kitchen"}}
```
```json
{"id":"u-w","ok":true}
```

#### `pairing_open`

Opens the gateway's window for pairing over the air; see section 6 for the whole flow. The response
is **delayed** until the window ends.

| Param | Type | Default | Meaning |
|-------|------|---------|---------|
| `window` | number | `60` | Seconds, `1..=600` |

| Outcome | Response |
|---------|----------|
| A node joined | `ok`, `{"joined": "<addr>"}` |
| The window ended, or `pairing_cancel` closed it | `ok`, `{"joined": null}` (not an error) |
| No answer within the window plus 15 s | `no_answer` (a join reported later still appears on `gateway/pairing`) |
| The dongle restarted, and the window closed with that | `gateway_restarted`, at once |

Errors: `busy` (a window is open already, or a cancelled one has not closed yet: try again), `full`
(the registry has its 16 nodes), `unsupported` (no hardware random generator), `storage` (a registry
written by another firmware build).

```json
{"id":"u-p","op":"pairing_open","params":{"window":60}}
```
```json
{"id":"u-p","ok":true,"result":{"joined":"0x0000cd34"}}
```

#### `pairing_cancel`

Closes an open pairing window. No params, no result. A pending `pairing_open` then answers
`{"joined": null}` and `gateway/pairing` returns to `{"state":"idle"}`. Harmless without an
open window.

```json
{"id":"u-c","op":"pairing_cancel"}
```
```json
{"id":"u-c","ok":true}
```

#### `queue_list`

The gateway's queue as the dongle has it. [`nodes/{addr}/queue`](#nodesaddrqueue) says what each item
is and has the commands that wait in the bridge too; this one has their age.

| Param | Type | Default | Meaning |
|-------|------|---------|---------|
| `addr` | string | all nodes | One node (address or current name) |

Each element: `addr` (the node), `ref` (the item), `age` (seconds since it was queued),
`ttl` (for how many seconds it is kept). Errors: `unknown_node`.

```json
{"id":"u-q","op":"queue_list"}
```
```json
{"id":"u-q","ok":true,"result":[{"addr":"0x0000ab12","ref":9,"age":12,"ttl":3600}]}
```

#### `queue_drop`

Takes commands for one node out of the queue.

| Param | Type | Default | Meaning |
|-------|------|---------|---------|
| `addr` | string | required | The node (address or current name) |
| `ref` | number | the whole queue | One item, `1..=65535` (the `ref` in `nodes/{addr}/queue`) |

Each shell line it removes ends at once with `dequeued`, and so does each set (on its `rejected`
topic). Without `ref`, every command goes that the node has not taken yet, the sets that wait in the
bridge among them, and an empty queue is no error. A `ref` that was already delivered is no longer on
the dongle (`not_found`), but the bridge stops waiting for its reply. Errors: `unknown_node`,
`not_found`. After a drop the dongle never answered, the bridge reconciles the queue and drops the
item if it is still there.

```json
{"id":"u-x","op":"queue_drop","params":{"addr":"0x0000ab12","ref":9}}
```
```json
{"id":"u-x","ok":true}
```

### 4.4 Key material and counter floors

`node_key_reveal` answers and `node_add` requests carry a node's AES-128 key in clear JSON. Treat
them as secrets: every subscriber of `gateway/rsp/+` sees a `node_key_reveal` answer and every
subscriber of `gateway/cmd` sees a `node_add` request, so use them only over loopback or TLS,
keep those topics away from untrusted clients (broker ACLs), and never log the payloads. (The
bridge's own screen redacts them.)

The floors exist because the radio's AES-CCM nonce is built from the sender's address and its
frame counter, and the counter belongs to the device, not to the key. If a key moves to a
gateway whose counter restarted (a replacement dongle at the old address, or the same dongle
after its store was wiped), that gateway would repeat nonces the key has already used, which
breaks CCM silently. So a moved key carries two floors, and `node_add` hands them to the new
gateway: it first raises its own TX counter to `tx_floor`, durably, then stores the key and
starts the node's replay window at `rx_floor`, so frames recorded earlier cannot be replayed
into it. A freshly minted key carries `0` for both. The floors are a **snapshot**: read them
with `node_key_reveal` right before the move and let the old gateway send nothing more; a key read
earlier (a backup), or one with `tx_floor` `4294967295`, cannot safely move to a gateway at the
old address: pair those nodes again instead. `tower nodes export` and `tower nodes import` move a
whole registry this way. Details: [`docs/firmware/radio.md`](../firmware/radio.md)
(*Network layer*, "A key's counter history moves with the key") and
[`security-model.md`](../security-model.md) (4.1 and residual risk 10).

## 5. Remote shell

A remote shell line runs in the node's shell (the same commands as its USB console) when the
node next talks to the gateway: a sleeping node only listens right after one of its own
uplinks, so the line waits in the gateway's queue until then. For a property, use `set` instead
(section 3): it is checked first, and it is confirmed.

**1. Subscribe** to `nodes/{addr}/shell/rsp` before sending.

**2. Request.** Publish on `nodes/{addr}/shell/req`, QoS 1, **not retained**. The bridge
accepts the address in either case (`0x0000ab12` or `0X0000AB12`), but always answers on the
lowercase topic (`nodes/0x0000ab12/shell/rsp`), so subscribe there:

| Field | Type | Default | Meaning |
|-------|------|---------|---------|
| `id` | string | required | Correlation id, the same rules as an RPC `id` (4.1) and the same duplicate memory |
| `line` | string | required | The command line, at most 56 bytes (the radio MTU) |
| `ttl` | number | `0` | For how many seconds the gateway keeps it, `1..=65535`; `0` or absent = 3600 (one hour) |

```json
{"id":"8b0f2c9a-1d2e-4c3b-9a8f-7e6d5c4b3a21","line":"system settings set sample-period=30","ttl":1800}
```

**3. Queued.** The bridge checks the node and the line and puts it into the gateway's queue. Success
publishes no response; instead [`nodes/{addr}/queue`](#nodesaddrqueue) gains an entry with the
request's `id`. A refusal ends the dialog at once (below).

**4. Delivered.** On the node's next confirmed uplink (a button event, a temperature report,
or its heartbeat, at the latest every `heartbeat` seconds, 900 by default) the dongle's
acknowledgement tells the node to listen and the dongle sends the line; the entry's `state` turns
`delivered`. The queue delivers one item per uplink; it holds 4 items in
all and 2 per node, in RAM, so a dongle restart loses it.

**5. Response.** The node runs the line and streams its reply as chunks, each published on
`nodes/{addr}/shell/rsp`:

| Field | Type | Meaning |
|-------|------|---------|
| `id` | string | The request's `id` (match it: other clients' dialogs with the node share the topic) |
| `chunk` | number | Chunk index, from `0` |
| `text` | string | This chunk's output (at most 56 bytes); concatenate the chunks in order |
| `truncated` | bool | A chunk was lost on the air (a gap in `chunk`): the output is incomplete. Sticky for the rest of the dialog |
| `done` | bool | The last message of the dialog |
| `ok` | bool | With `done` only: the command did what it was asked |
| `error` | object | With `ok` `false` only: `code` and `message` (4.2) |

```json
{"id":"abc","chunk":0,"text":"heartbeat: 900\n","truncated":false,"done":true,"ok":true}
```

When `done` arrives the entry leaves the `queue`.

Every accepted request ends with exactly one message carrying `done: true`, in one of three ways:

- **The command succeeded:** `ok` is `true`.
- **The node ran it and it failed:** `not_found`, `bad_argument`, `storage`, `denied` (a command for
  the USB console only), `busy` or `failed`. The `text` of the chunks is what the node said.
- **It did not run, or nobody can tell:** every other code of the *Shell* column in 4.2, written by
  the bridge; `text` is then empty.

| `code` | When |
|--------|------|
| `unknown_node` | The node is not registered |
| `too_long` | `line` over 56 bytes |
| `full` | The gateway's queue is full |
| `gateway_offline`, `no_answer` | The line never reached the dongle, or the dongle did not answer; `no_answer` also when the line was delivered and no reply came for 30 s (each chunk restarts the wait) |
| `expired` | No delivery to the node was acknowledged within `ttl` (it did not wake, or only the acknowledgement was lost, in which case it may have run the command); without any report of the dongle, `ttl` plus 30 s |
| `gateway_restarted` | The dongle restarted; its queue is gone (send the line again) |
| `lost` | Found missing after the serial link came back |
| `dequeued` | Dropped with `queue_drop` |
| `node_gone` | The node was removed |

```json
{"id":"8b0f2c9a-1d2e-4c3b-9a8f-7e6d5c4b3a21","chunk":0,"text":"","truncated":false,"done":true,"ok":false,"error":{"code":"expired","message":"its time in the queue was up without a confirmed delivery"}}
```

A request whose `id` is invalid or repeated, that does not parse (e.g. a `ttl` over 65535), or
whose topic does not hold an address (`0x` or `0X` and exactly 8 hex digits, in either case)
gets no response. Remote commands that would cut a node off (`system eeprom wipe`, setting its `addr`
or `band`) end with `denied`; `system reboot` works. The gateway may deliver a
line more than once; the node recognizes a re-delivery and does not run it again.

## 6. Pairing over MQTT

Pairing over the air adds a new node with an X25519 key agreement: no key travels, and a listener learns
nothing. It does not detect an active attacker during the window; where that matters, pair over
the node's USB cable instead (`tower nodes add --cable`, or `node_add` with a key of your own;
[security-model.md](../security-model.md), section 4.2).

1. Subscribe to `gateway/pairing` and `gateway/rsp/+`.
2. Send `pairing_open` with the window you need (default 60 s, at most 600 s) and wait up to the
   window plus 20 s for the response. `gateway/pairing` turns to `{"state":"open","remaining":N}`
   and counts down every second.
3. Put the node in join mode: hold its Core button for 5 s, until the LED blinks fast
   (docs/firmware/taf.md). The same for a node whose gateway forgot it or is gone; one whose old
   gateway still answers is removed there first, or paired with its power-up gesture. Pairing over the
   air never re-keys an address the gateway still has registered, so `node_remove` it here first;
   `gateway/pairing` names such a node in `refused`.
4. On a join, `gateway/pairing` becomes `{"state":"idle","joined":"0x0000cd34"}`
   and the request answers `{"joined":"0x0000cd34"}`. The node then appears on
   `nodes/{addr}` without a name, and the bridge names it `button:0` (or the next free index)
   when its first description arrives, a few seconds later. Rename it with `node_rename`.
5. If no node joined, `gateway/pairing` returns to `{"state":"idle"}` and the request answers
   `{"joined":null}`. `pairing_cancel` ends the window early the same way.

**Late joins.** The dongle can commit a join a few seconds after the window (an EEPROM
compaction during the registry write); the bridge waits the window plus 15 s. If the dongle
reports a join even later, after `pairing_open` already answered with `no_answer`, the
node is registered all the same and the join is published on `gateway/pairing` with `joined`.
A robust integration therefore watches `gateway/pairing` for `joined` rather than
relying on the RPC answer alone.

## 7. Home Assistant

Home Assistant finds the nodes by itself once its MQTT integration is connected to the same broker: TOWER
Playground's gateway always tells it, `tower gateway` with `--home-assistant`. It is told outside the prefix, as its
[MQTT discovery](https://www.home-assistant.io/integrations/mqtt/#mqtt-discovery) wants it: a retained message for
each node on

`homeassistant/device/tower_{addr}/config`

(here `{addr}` has no `0x`), which says what the node has and on which topics of section 2. It follows from the
node's [property table](#tablesfingerprint), so a node with an app of your own is there as well. For a climate
monitor called `kitchen` that has reported its humidity:

```json
{
  "device": {
    "identifiers": ["tower_0000ab12"],
    "name": "kitchen",
    "manufacturer": "HARDWARIO",
    "model": "TOWER climate",
    "serial_number": "0x0000ab12"
  },
  "origin": {"name": "TOWER", "support_url": "https://github.com/hardwario/tower"},
  "availability": [
    {
      "topic": "tower/gateway/status",
      "value_template": "{{ 'online' if value_json.state == 'online' else 'offline' }}"
    },
    {
      "topic": "tower/nodes/0x0000ab12",
      "value_template": "{{ 'offline' if value_json.health == 'lost' else 'online' }}"
    }
  ],
  "availability_mode": "all",
  "qos": 1,
  "components": {
    "sensor_humidity": {
      "platform": "sensor",
      "name": "Humidity",
      "unique_id": "tower_0000ab12_humidity",
      "state_topic": "tower/nodes/0x0000ab12/state/humidity",
      "value_template": "{{ value_json.value }}",
      "device_class": "humidity",
      "unit_of_measurement": "%",
      "state_class": "measurement"
    },
    "event_button": {
      "platform": "event",
      "name": "Button",
      "unique_id": "tower_0000ab12_button",
      "state_topic": "tower/nodes/0x0000ab12/event/button",
      "event_types": ["press", "release", "click", "hold"],
      "value_template": "{\"event_type\": \"{{ value_json.value }}\"}"
    },
    "event_tilt": {
      "platform": "event",
      "name": "Tilt",
      "unique_id": "tower_0000ab12_tilt",
      "state_topic": "tower/nodes/0x0000ab12/event/tilt",
      "event_types": ["tilt"],
      "value_template": "{\"event_type\": \"tilt\", \"value\": {{ value_json.value | tojson }}}"
    },
    "sensor_rssi": {
      "platform": "sensor",
      "name": "Signal",
      "unique_id": "tower_0000ab12_rssi",
      "state_topic": "tower/nodes/0x0000ab12",
      "value_template": "{{ value_json.rssi }}",
      "device_class": "signal_strength",
      "unit_of_measurement": "dBm",
      "state_class": "measurement",
      "entity_category": "diagnostic"
    }
  }
}
```

What becomes of a property:

| Property | In Home Assistant |
|----------|-------------------|
| a number, a text or a colour that is measured | `sensor`, with its unit and, where Home Assistant knows the quantity, its `device_class` |
| a number that can be set | `number`, with its range |
| `count-a`, `count-b` | `sensor` whose count only goes up, for the statistics; it is set over MQTT or in TOWER |
| a yes or no | `binary_sensor`; one that can be set a `switch` |
| `contact-a`, `contact-b` | `binary_sensor` of an opening: on is open |
| a choice that can be set | `select` |
| `setpoint` and `mode` | one `climate`: `manual` is its `heat`, `demand` its action |
| `strip`, `strip-brightness`, `strip-color`, `strip-effect` | one `light` |
| `motion` | `binary_sensor`, on from a motion until `motion-holdoff` and 5 s have passed without another |
| another event | `event` |
| a setting | nothing: it stays with TOWER |

Besides, every node has its `Signal`, the RSSI of its last uplink. A property that the node has not reported is left
out until it does, and all of a node is *unavailable* while it is `lost` or the gateway is not `online`. The name is
the node's; a node renamed or removed is so there too. A node that runs another app keeps what both apps have. When the
bridge stops, the messages stay, and Home Assistant shows the nodes as unavailable.

A bridge first listens, for 2 s, to what the broker has of these messages, and then puts it right: nodes that are gone
from its gateway are taken out (another Radio Dongle was chosen, or a node was removed while it did not run). It
knows its own by the `gateway/status` they name, so gateways on one broker, each with a prefix of its own, leave each
other's nodes alone; a node that was paired with another gateway meanwhile belongs to the one that hears it. A bridge
that runs without `--home-assistant` touches none of it. To take a node out by hand, clear its message:

```sh
mosquitto_pub -h 127.0.0.1 -t homeassistant/device/tower_0000ab12/config -r -n
```

## 8. Worked examples

The examples use the default prefix and the embedded broker on loopback; for TLS add the flags
from section 1 (`-h <name> -p 8883 --cafile ca.pem -u <user> -P <password>`) to every command.

**Watch everything:**

```sh
mosquitto_sub -h 127.0.0.1 -t 'tower/#' -v
```

**Check the gateway and the schema** (the retained status arrives at once):

```sh
mosquitto_sub -h 127.0.0.1 -t tower/gateway/status -C 1 -W 5
# {"state":"online","schema":9,"addr":"0x0000ab12",...}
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
# tower/gateway/rsp/<id> {"id":"<id>","ok":true,"result":[{"addr":"0x0000ab12",...}]}
```

With other clients active, read more than one message (`-C`) and pick the one with your `id`.

**Set a property, and see how it ends** (Ctrl-C ends the subscriber here and in the next two
examples):

```sh
node=0x0000cd34
mosquitto_sub -h 127.0.0.1 -q 1 -v -t "tower/nodes/$node/queue" \
  -t "tower/nodes/$node/state/setpoint" -t "tower/nodes/$node/rejected/setpoint" &
sleep 0.5
mosquitto_pub -h 127.0.0.1 -q 1 -t "tower/nodes/$node/set/setpoint" -m 21.5
# tower/nodes/0x0000cd34/queue [{"ref":4,"state":"queued","kind":"set","prop":"setpoint","value":21.5}]
# ... the node wakes ...
# tower/nodes/0x0000cd34/queue []
# tower/nodes/0x0000cd34/state/setpoint {"value":21.5,"ts":1700000000}
```

**A remote shell command** (the reply arrives when the node next wakes):

```sh
node=0x0000ab12
id=$(uuidgen)
mosquitto_sub -h 127.0.0.1 -q 1 -v \
  -t "tower/nodes/$node/shell/rsp" -t "tower/nodes/$node/queue" &
sleep 0.5
mosquitto_pub -h 127.0.0.1 -q 1 -t "tower/nodes/$node/shell/req" \
  -m "{\"id\":\"$id\",\"line\":\"system settings set sample-period=30\"}"
# tower/nodes/0x0000ab12/queue [{"ref":3,"state":"queued","kind":"shell","id":"<id>","line":"system settings set sample-period=30"}]
# ... the node wakes ...
# tower/nodes/0x0000ab12/shell/rsp {"id":"<id>","chunk":0,"text":"sample-period: 30\n","truncated":false,"done":true,"ok":true}
# tower/nodes/0x0000ab12/queue []
```

**Pair a node over the air:**

```sh
mosquitto_sub -h 127.0.0.1 -q 1 -v -t tower/gateway/pairing -t 'tower/gateway/rsp/+' &
sleep 0.5
mosquitto_pub -h 127.0.0.1 -q 1 -t tower/gateway/cmd \
  -m "{\"id\":\"$(uuidgen)\",\"op\":\"pairing_open\",\"params\":{\"window\":60}}"
# tower/gateway/pairing {"state":"open","remaining":60}
# ... hold the node's button ...
# tower/gateway/pairing {"state":"idle","joined":"0x0000cd34"}
# tower/gateway/rsp/<id> {"id":"<id>","ok":true,"result":{"joined":"0x0000cd34"}}
```

**Over TLS with a login** (the embedded broker served with `--broker 0.0.0.0:8883
--broker-tls-identity broker.p12` and a login):

```sh
mosquitto_pub -h gateway.local -p 8883 --cafile ca.pem -u ops -P "$TOWER_MQTT_PASSWORD" \
  -q 1 -t tower/gateway/cmd -m "{\"id\":\"$(uuidgen)\",\"op\":\"describe\"}"
```

**Node-RED**: an *mqtt in* node on `tower/nodes/+/event/#` with QoS 1 and a parsed JSON output
gives one message per event; the node address is the third topic level with the default prefix
(`msg.topic.split("/")[2]`), and `msg.payload.counter` de-duplicates redeliveries.
