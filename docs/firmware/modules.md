# The Climate, CO2, Relay and Sensor Modules, the VOC-LP Tag

TOWER modules that live on the board's I2C bus. Only the Sensor Module has pins of its own, its terminals:

| Module | What it is | Driver | In the app |
|--------|------------|--------|------------|
| **Climate Module** | Humidity, illuminance, pressure (and a thermometer) | `tower::modules::climate` | `radio_climate` |
| **CO2 Module** | A Senseair LP8 NDIR sensor with its own energy reservoir | `tower::modules::co2` | `radio_climate` |
| **VOC-LP Tag** | A Sensirion SGPC3 gas sensor, in a tag socket of a module | `tower::modules::voc` | `radio_climate` |
| **Relay Module** | A latching (bistable) relay, one changeover contact | `tower::modules::relay` | `radio_actuator` |
| **Sensor Module** | Terminals for a cable, with pull-ups and a switched supply | `tower::modules::sensor` | `radio_sensor` |

Two rules hold for all of them:

- **Nothing has to be fitted.** Every driver starts with a `probe` that says whether its module
  answers; the apps look for a missing module again and again (cheaply: a few addresses that do
  not acknowledge) and drop one that stops answering. A node runs the same with any of them, all
  of them or none.
- **Nothing runs between uses.** Every part converts or switches once when asked and is back in
  its lowest-power state before the driver returns; the MCU sleeps (STOP) through every wait. (The one
  exceptions are the gas sensor's start and the supply of a 1-Wire cable, both below.)

The arithmetic, the frames and the pin patterns are in the hardware-free crate
[`tower-modules`](../../crates/modules) (host-tested against datasheet vectors); the drivers in
`firmware/src/` do the bus traffic and the timing.

## What is on the bus

| Module | Part | Address | Part driver | Note |
|--------|------|---------|-------------|------|
| Climate (first revision) | SHT20, humidity | `0x40` | `tower::drivers::sht20` | Also the Humidity Tag |
| Climate (first revision) | TMP112, temperature | `0x48` | `tower::drivers::tmp112` | The room's temperature, `temperature/climate` (below) |
| Climate (second revision) | SHT30, humidity and temperature | `0x45` | `tower::drivers::sht30` | Not on the bench yet |
| Climate | OPT3001, illuminance | `0x44` | `tower::drivers::opt3001` | Also the Lux Meter Tag |
| Climate | MPL3115A2, pressure | `0x60` | `tower::drivers::mpl3115a2` | Also the Barometer Tag |
| CO2 | TCA9534A, the power switches and RDY | `0x38` | `tower::drivers::tca9534a` | |
| CO2 | SC16IS740, UART to the LP8 | `0x4D` | `tower::drivers::sc16is740` | 9600 baud, 8N2 |
| VOC-LP Tag | SGPC3, volatile organic compounds | `0x58` | `tower::drivers::sgpc3` | The VOC Tag's SGP30 has the same address; it is told apart and left alone |
| Sensor | TCA9534A, the pull-ups and the supply | `0x3E` | `tower::drivers::tca9534a` | |
| Relay | TCA9534A, the H-bridge and two LEDs | `0x3B` (`0x3F`; a TCA9534 at `0x23`, `0x27`) | `tower::drivers::tca9534a` | All four are probed |

The part drivers are generic over `embedded_hal::i2c::I2c`, like `tmp112` and `lis2dh12`. The
module drivers take the board's shared [`I2cBus`](sdk.md) and do each burst of transfers through
its `raw` access with one `rest` at the end, so the board's ATSHA204A is put back to sleep once
per burst with an awaited delay instead of a 3 ms busy-wait after every transfer.

`examples/i2c_scan` lists what answers, with the part each address usually is. It probes with a
register pointer write and, failing that, a read: the bare one-byte read it used before missed
the two expanders of the bench stack. The SHT20 answers neither (it takes commands and has
nothing to read before it measured), so `0x40` is probed with its "read user register" command.

## Climate Module (`tower::modules::climate`)

```rust
let mut climate = ClimateModule::new(bus);
loop {
    climate.probe().await;            // finds parts not known yet; no traffic when all are known
    let r = climate.measure().await;  // r.temperature, r.humidity, r.illuminance, r.pressure
    Timer::after_secs(60).await;
}
```

`measure` starts every conversion at once and collects each when it is due:

| Part | Mode | Ready after | Idle | Per measurement (datasheet) |
|------|------|-------------|------|-----------------------------|
| TMP112 | one shot from shutdown | 35 ms | 1 µA | about 1 µC |
| SHT20 | "no hold master" humidity, 12 bit | 29 ms | 0.15 µA | about 9 µC |
| SHT30 | single shot, high repeatability | 16 ms | 0.2 µA | about 13 µC |
| MPL3115A2 | one shot from standby, 16 samples | 66 ms | 2 µA | about 38 µC |
| OPT3001 | single shot, automatic range, 800 ms | 880 ms | 0.3 µA | about 2 µC |

A round therefore takes about 0.9 s (the light sensor), a few milliseconds of it with the MCU
awake. At one round a minute the parts add about 1 µA to the node's average on top of their
2.5 µA of standby. These are the datasheets' figures: the bench has no PPK2 yet (TASKS.md, T4).
(The time awake is measured: about 17 ms for a round of `radio_climate` in all, the runtime's part
included; [results](results/2026-12-31.md).)

Choices worth knowing:

- **The barometer averages 16 samples**, not the part's 128: about 5 Pa RMS of noise against a
  reported unit of 10 Pa, for a seventh of the charge.
- **The module's thermometer is the room's (`temperature/climate`).** Its TMP112 powers up
  converting four times a second (about 10 µA); `probe` puts it into shutdown (1 µA) and each
  round converts it once. `Readings::temperature` is that reading (the SHT30's on the second
  revision). It is the better thermometer for the room: on the bench the Core Module's own
  TMP112 (`temperature/system`), on the board with the USB bridge and the regulator, read
  0.5 °C above it.
- **The other thermometers.** The barometer's die temperature comes with every pressure
  reading; an SHT20's own costs a second conversion (85 ms, about 25 µC).
- **A part that fails three rounds in a row counts as gone** and is looked for again; a
  barometer found again is set up anew (one that lost its power lost its data-ready flags).
- **The SHT20 does not acknowledge while it converts**: a read that comes too early is a NACK
  and is tried again 10 ms later. An answer of the wrong kind (a stale temperature) or with a
  bad CRC is refused.

## CO2 Module (`tower::modules::co2`)

The LP8 is built for batteries: it is powered for one measurement at a time and keeps nothing in
between. The module adds a capacitor that supplies the lamp's pulse (which a battery could not),
and an expander that switches everything:

| Expander pin | Line | |
|--------------|------|-|
| P1 | The capacitor's charging | Made an output (low) to switch on; an input lets the pull-up switch it off |
| P2 | The sensor's supply (VDD2) | Likewise |
| P3 | The sensor's enable | Likewise |
| P6 | The UART bridge's reset | Low pulse at `probe` |
| P7 | RDY from the LP8 | Input |
| P0, P4 | | Always outputs, as the legacy SDK had them |

A measurement is two calls, with a wait the caller is free to sleep through:

```rust
if let Some(mut co2) = Co2Module::probe(bus).await {
    loop {
        Timer::after(co2.charge().await?).await;   // 60 s for an empty capacitor, 5 s for a top-up
        let m = co2.measure(pressure).await?;      // about 0.6 s; everything off again afterwards
        if let Some(ppm) = m.ppm() { /* ... */ }
        Timer::after_secs(300).await;
    }
}
```

What `measure` does, with the LP8 guideline's timing and the legacy SDK's margins:

| Step | Time from power on |
|------|--------------------|
| UART bridge woken and set up, supply and enable on | 0 |
| RDY low (polled every 10 ms from 140 ms) | 136 to 191 ms |
| Write: calculation control, the sensor state (23 B), the pressure; 33 B, 38 ms on the wire | |
| Acknowledgement (4 B) | within 300 ms of the write |
| RDY high: the measurement is done | by about 370 ms |
| Read 44 B from RAM 0x80; the reply is 49 B, 56 ms on the wire | |
| Everything off, the UART bridge asleep | about 0.6 s |

- **The cost is the lamp**: 3.6 mC per measurement by the LP8's datasheet, as much as a few
  hundred rounds of the Climate Module. The average is set by the period: about 12 µA at one
  measurement in 5 minutes, 225 µA at the sensor's minimum of 16 s.
- **Charging**: a minute for a capacitor that may be empty (the first measurement, and after one
  whose status says the capacitor ran short, or that failed), 5 s before every other one, off in
  between. These are the legacy SDK's times.
- **The UART bridge sleeps between measurements** (its oscillator stopped, 30 µA at most by its
  datasheet) and is awake for the exchange: a sleeping SC16IS740 wakes on a start bit but can
  garble that first byte. It is set up again before every measurement, so a module plugged in
  after boot works.
- **The sensor state** (the noise filter and the baseline history) is carried in RAM from each
  reply into the next write. It lasts until a reset; the first measurement after one starts the
  filter over. Every 8 days of uptime the driver asks for an automatic baseline correction (the
  lowest reading since the last one is taken as fresh air, 400 ppm), as the LP8 guideline says.
- **The value** is the filtered, pressure compensated concentration (RAM 0xAA), the one the
  datasheet specifies the accuracy for (±50 ppm ±3 % of the reading). Pass the barometer's
  pressure when there is one; without it the sensor assumes 1012.4 hPa. `Measurement::ppm` is
  `None` when the sensor's own status says the reading is not to be trusted (anything but a
  failed calibration) or it is outside 0 to 10000 ppm.
- **Errors** name the step that failed (`LP8 not ready`, `LP8 did not acknowledge`, ...); the
  module is switched off after every one. Three failures in a row and `gone()` says so
  (`radio_climate` then leaves the module alone for ten minutes before it looks again).

## VOC-LP Tag (`tower::modules::voc`)

```rust
if let Some(mut voc) = VocTag::probe(bus).await {
    loop {
        Timer::at(voc.due()).await;
        let ppb = voc.measure(Some((2150, 453))).await?;   // 21.50 °C, 45.3 %; None for the first one
    }
}
```

The SGPC3 measures the sum of volatile organic compounds (TVOC) in parts per billion. It is a sensor with
a memory, and that decides how it is used:

- **Even steps.** Its algorithm follows the signal and takes the cleanest air of the past as its baseline,
  and it counts on a measurement every 30 s in the ultra-low-power mode (every 2 s in the other one). So
  `due()` sets the pace and not the app: `radio_climate` measures between its rounds, whatever
  `sample-period` is, and reports the last value with the next round.
- **What it costs**: 65 µA on average by the datasheet (40 ms of its hot plate at 49 mA, every 30 s), the
  most of a climate node. A node with this tag empties its batteries several times as fast as one without.
- **The start.** After a power-up the driver sets the mode, starts the algorithm and leaves the hot plate
  on for 3 minutes (about 2.5 mAh, once), as Sensirion recommends: it shortens the settling to about 5 h.
  The accuracy of the datasheet holds after a day. The first answer after a start is always 0, and a tag on the
  bench of the previous generation went on to answer 0 for up to five minutes: a 0 in that time is left out.
- **A node that restarts** (a new firmware, a reboot) finds the sensor powered: its baseline is read before
  the start and written back after it, so the day it learned is not lost. After a change of batteries it
  learns anew; nothing is kept in the EEPROM.
- **Humidity** changes the signal: every measurement is compensated with the absolute humidity, computed
  from the humidity sensor's own temperature and relative humidity (`tower_modules::sgpc3`, integers,
  within 2 % of the datasheet's formula).
- **Three failures in a row** and `gone()` says so; `radio_climate` looks for it again after ten minutes.

## Relay Module (`tower::modules::relay`)

A latching relay keeps its position without current, so the module costs energy only when it
switches: one 20 ms coil pulse (from the module's reservoir capacitor) and five short bus
transfers. The H-bridge is on the expander's pins:

| Pin | Line | On when |
|-----|------|---------|
| P0, P1 | Green LED (on), red LED (off) | high |
| P4 | `RELAY_F_H`, P-channel high side | low |
| P5 | `RELAY_T_L`, N-channel low side | high |
| P6 | `RELAY_T_H`, P-channel high side | low |
| P7 | `RELAY_F_L`, N-channel low side | high |

"On" is the T direction (the legacy SDK's `true`, the green LED), "off" the F direction.

```rust
if let Some(mut relay) = RelayModule::probe(bus).await {
    relay.set(true, Led::Off).await?;
}
```

- **The coil is never left energised.** The bridge is released after the pulse even when the
  bus fails (three tries); every switch first writes the idle pattern and the pin directions
  (the module may have lost its power since the last one); and `probe` begins by releasing the
  bridge, which also ends a pulse that an MCU reset cut short. A host test checks that no
  pattern turns on both transistors of a bridge leg.
- **The output register is written before the pins become outputs.** It reads `0xFF` after
  power-up, which would turn both low-side transistors on.
- **The position is not readable.** `state()` is `None` until the relay has been switched; a
  `set` pulses the coil also when the relay is already there, which is what makes the position
  known.
- **The LEDs are dark unless asked for** (`Led::State` lights the position's LED): a lit LED
  costs more than the rest of a battery node.
- **Two pulses are at least 300 ms apart**, so the capacitor recharges.

## Sensor Module (`tower::modules::sensor`)

The module has terminals and no sensor. An expander switches a pull-up of 56 Ω or 4.7 kΩ on terminals A, B
and C, and on revision 1.1 also VDD; every output is active low:

| Expander pin | Line |
|--------------|------|
| P0, P1 | Connected to each other on revision 1.1, which is how `SensorModule::probe` tells it from 1.0 |
| P3 | VDD (revision 1.1) |
| P4, P5 | Terminal A, 56 Ω and 4.7 kΩ |
| P6, P7 | Terminal B, 4.7 kΩ and 56 Ω |

Terminal A is the MCU's PA4 (header P4), B is PA5 (P5). Terminal C (PA6) is not used: on revision 1.1 it is
tied to GND from the factory, and its interrupt line is the accelerometer's.

What can be on a terminal:

- **Pulses** (`Line::count`) of a meter or a flow sensor whose contact closes between the terminal and GND.
  They are counted in the line's interrupt, out of the times of its edges alone (`tower_modules::pulse`): no
  timer runs, a pulse that comes while the radio sends is not lost, and the MCU is awake for a few
  microseconds an edge. A pulse, and the line after it, has to hold for `debounce`.
- **A contact** (`Line::contact`). While it is open its closing is an interrupt; while it is closed the
  pull-up (40 kΩ, the MCU's own) would cost 75 µA, so it is on for 1 ms twice a second and the opening is seen
  half a second late at the most.
- **A flood detector** (`SensorModule::is_open`), a Jablotron LD-81: a contact that opens in water. It wants the
  module's 4.7 kΩ, which is on for 5 ms every 5 s. A cut cable reads as water, too.
- **1-Wire** (`Cable`) on terminal B: a Soil Sensor and up to three DS18B20 thermometers.

### 1-Wire

The supply of the cable is VDD and, for the line, terminal B's 4.7 kΩ; on revision 1.0, which has no VDD, it is
terminal A's 56 Ω. It stays on as long as something answers: everything on the cable waits at a few µA, and a
Soil Sensor would need 0.75 s after each power-up. With nothing on the cable it is switched off and on again
for a look in every round.

The time slots are made in software, each one's short part (62 µs at the most) with the interrupts off. The
search, the CRCs and the devices are in `tower-modules`, tested on a simulated bus:

| Device | Family | How it is read |
|--------|--------|----------------|
| DS18B20, a thermometer | `0x28` | 12 bits, 750 ms; the CRC and the value a part has before its first conversion (85 °C) are refused |
| The Soil Sensor: a DS28E17 bridge to I2C | `0x19` | Behind it a TMP112 (`0x48`) and a ZSSC3123 (`0x28`), which measures a capacitance: 200 ms |

- **The bridge sleeps between measurements**, and every reset of the bus wakes every bridge. So the command to
  sleep goes to all of them and is the last one on the bus.
- **What the bridge reads carries no CRC.** Both values are read twice and have to agree.
- **The moisture is a raw number**, about 6500 in the air and 13000 in water, and different from sensor to
  sensor. `moisture-dry` and `moisture-wet` say what is 0 % and 100 %.
- **A thermometer keeps its number** while the node runs, also when another one is unplugged
  (`onewire::place`); a new one takes the number of one that is gone. At the start they are numbered in the
  order of their serial numbers.

## In the apps

**`radio_climate`** reads the Climate Module in the runtime's sampling round (every `sample-period`;
`taf::round`), so a round's news is one uplink. The thermometers are the group `temperature/` on MQTT,
each named for where it sits, and none is a plain `temperature`: `temperature/climate` is the module's
(the room's), next to the Core Module's `temperature/system` that every taf node reports. The app also
reports the other sensors' own (`temperature/hygrometer`, `temperature/barometer`, `temperature/co2`):
there to compare and to diagnose. Each is held to `temperature-delta`. There is no setting to turn them off:
only the SHT20's costs a measurement (36 mC a day at a 60 s round), and a report holds ten values, so
the ten states of a node with every sensor are still one uplink with the heartbeat. A value is news
once it moved by its delta since it was last sent: `humidity-delta` (2 %), `pressure-delta` (1 hPa),
`co2-delta` (50 ppm), `tvoc-delta` (50 ppb) and `illuminance-delta` (20 % of the reading, 1 lx at the least); everything goes
again with the heartbeat. A sensor that stops answering leaves the reports, and so does the CO2 after
three measurements in a row whose value the sensor withheld. CO2 is measured every `co2-period` (300 s)
in the first round after it: the charging starts 5 s before that round (a minute before the first
measurement), and the reading is compensated with the round's pressure. `climate status` (USB console and
remote shell) shows the sensors found and their last values. The app is built at opt-level "z" (the
drivers cost 14 KB at "s", which left the r1 board 2.4 KB; docs/decisions.md, D15).

With an **LCD Module** (looked for at the start; Core Module r2) the node shows the values it has, three on
a page: temperature, humidity and CO2, then VOC, pressure and light. The left and the right button turn the
pages; a hold, or both buttons, open the menu: pairing, the node's addresses, the factory reset (the
module's buttons share the Core button's line, so its gestures are in the menu). The menu and its pages are
`tower::node_pages`, which the thermostat has too; the rows are `tower::hmi::value`. The screen costs 24 KB
of flash, which leaves 4 KB (r2); the r1 has no room for it in its RAM.

**`radio_sensor`** has a setting for each terminal, `input-a` and `input-b`: the module cannot know what is on
it. What is on 1-Wire it finds by itself: the cable is searched in every round while nothing is on it, and every
ten minutes once something is. Only the states of the terminals' present roles are reported. The counts go up
with the round and to the EEPROM every 5 minutes, at once when they are set and when a terminal changes its
role. `sensor status` shows the module, its revision, the terminals and each 1-Wire device with its number.
Pulses and contacts work without the module as well, on header P4 and P5 against GND.

**`radio_actuator`** looks for the Relay Module at start and every 10 s while it is missing. When
it is found its relay is pulsed to the `relay-boot` state (`off`, `on`, or `last` from EEPROM),
the same setting the Power Module's relay follows (with `last`, what a relay did under another
`relay-boot` counts too: its state is stored whatever the setting). `signal-relay` is a control like
`power-relay`, the Power Module's (`nodes/{addr}/set/signal-relay`), reported only while the
module answers. A click of the Core
button switches the Power Module's relay and the Relay Module's with it; the module's LED shows
the position while the `led` setting is on.

## Bench results

2026-11-10, a Core Module r2 with all three modules, a Core Module r1 with none; the full record
is [results/2026-11-10.md](results/2026-11-10.md).

- **Climate Module**: found in the first round; 36.1 to 36.5 %, 47.9 to 48.6 lx, 949.9 to
  950.3 hPa over an hour in a lit, closed room.
- **CO2 Module**: 695 to 721 ppm in the same room; the first value 67 s after boot (the first
  charge), then one per `co2-period`; no failed or withheld measurement.
- **Relay Module**: found and pulsed to `relay-boot` at start; 42 ms from a click of the Core
  button to the switch (the 20 ms pulse included); a `set` from MQTT confirmed within a second.
- **Without the modules** (the r1): `sensors: none`, the temperature reported as before, no
  warning.
- **Over the radio**: every value on its MQTT `state` topic; with each delta at its minimum one
  uplink per round, carrying what moved.
- **Budget** (2026-12-31): `radio_climate` peaks at 5.1 KB of its 11.0 KB of stack (r2, "z") and
  leaves 35.8 KB of flash (21.6 KB on the r1); `radio_actuator`, which drives the Relay Module,
  peaks at 5.3 KB of 9.2 KB and leaves 18.9 KB of flash.
- **HIL**: `hil/tests/modules.rs` repeats the first three on the bench (`just hil bench
  modules_`).

## Not verified yet

- **Currents.** Every power figure here is from the datasheets; the idle floor with the modules
  fitted and the charge of a round and of a CO2 measurement need the PPK2 (TASKS.md, T4).
- **The VOC-LP Tag and the climate node's screen** (T89): written from the datasheet and the previous
  generation's driver, host-tested, never on hardware.
- **The Sensor Module and everything on it** (T90): written from the datasheets and the previous generation's
  SDK; 1-Wire, its devices and the pulse counter are tested against a simulated bus, never on hardware.
- **The SHT30** (Climate Module, second revision): written from the datasheet and host-tested,
  never on hardware.
- **The relay's contacts**: the expander takes every write of a switch, but nobody was at the
  bench to hear the relay or to measure which contact closes for "on".
- **An automatic baseline correction**: it comes after 8 days of uptime.
