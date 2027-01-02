# Getting started

From a kit on the table to its values on your screen, and from there wherever you want them. Two
kinds of boards take part:

- the **Radio Dongle**, the USB stick: it is the gateway of the network and stays plugged into the
  computer;
- the **Core Module**, with the modules that go with it: a node of the network. It measures or
  switches, runs on batteries, and needs a USB cable only to get its firmware.

**With clicks, or in a terminal.** TOWER Playground, the desktop app, leads through all of this by itself:
install it from the [releases](https://github.com/hardwario/tower/releases), plug the boards in and follow the
Dashboard ([its manual](gui/manual/en.md)). The firmware is in it. This page is the same way in a terminal, with
`tower`. Only one of the two can be the gateway at a time.

No boards at hand? Install `tower` (step 1), start `tower gateway --simulate` and go on at step 4: a
simulated network with a node of each kind behaves as a real one.

## 1. Install `tower`

`tower` is one program for everything here: [how to install it](cli/cli.md#install) on macOS, Linux
or Windows. With it take `tower-firmware-vX.Y.Z.zip` of the **same**
[release](https://github.com/hardwario/tower/releases) and unpack it: `tower` talks only to the
firmware it was released with.

If you build from the sources instead, `just install-cli` installs `tower`, and
`just fw flash app radio_gateway` stands for `tower flash radio_gateway.bin` below.

## 2. See the boards

Plug both boards in and ask what is there:

```sh
tower devices --ask
# /dev/cu.usbserial-2120  Radio Dongle    no answer (no TOWER firmware, or it is not running)
# /dev/cu.usbserial-2110  Core Module     no answer (no TOWER firmware, or it is not running)
```

The first column is the name of the board's port, on Windows `COM3` and the like. No answer is what
a board says that has another firmware than this one, or none.

## 3. Load the firmware

The gateway goes into the dongle:

```sh
tower flash -d /dev/cu.usbserial-2120 radio_gateway.bin
```

What goes into the Core Module depends on what it is to do:

| The node | Firmware | The modules it uses |
|---|---|---|
| A button, a thermometer, a tilt sensor | `radio_button.bin` | None |
| The climate of a room | `radio_climate.bin` | Climate Module, CO2 Module or a sensor tag (VOC-LP, Humidity, Barometer, Lux Meter), any of them together; an LCD Module shows the values |
| A motion detector | `radio_motion.bin` | PIR Module |
| A vibration sensor, of a machine or a door | `radio_motion.bin` | None |
| A counter of a meter's pulses, a door contact, a flood detector, the soil's moisture, thermometers on a cable | `radio_sensor.bin` | Sensor Module |
| A switch, an LED strip | `radio_actuator.bin` | Relay Module, Power Module |
| A thermostat | `radio_thermostat.bin` | LCD Module |

```sh
tower flash -d /dev/cu.usbserial-2110 radio_climate.bin
```

These files are for the Core Module sold today, with one button. The first one had two and a USB socket of
its own (`tower devices` calls it `Core Module r1`): for it take the file with `-r1` in its name, such as
`radio_climate-r1.bin`. There is none for the switch, which does not fit into it, and the thermostat has no
screen there. One that has never had TOWER firmware is started for flashing by hand first: hold BOOT, press and
release RESET, release BOOT.

**In North America** set the band of both boards now, before they are paired. They come set for
Europe:

```sh
tower exec -d /dev/cu.usbserial-2120 "system settings set band=us915"
tower exec -d /dev/cu.usbserial-2110 "system settings set band=us915"
tower reset -d /dev/cu.usbserial-2120
tower reset -d /dev/cu.usbserial-2110
```

Then unplug the Core Module and give it its batteries, or leave it on the cable; it makes no
difference to the radio. All but the switch sleep between their reports. The switch listens all the
time, so it needs a power supply.

## 4. Start the gateway

```sh
tower gateway
```

It finds the dongle by itself. The nodes are on the left, the values and the settings of the
selected one on the right; the bottom row lists the keys that work, and `?` explains them all.

![The gateway: nodes and radio on the left, the selected node's values and shell on the right](cli/img/gateway.svg)

## 5. Pair the node

1. Press **P** and choose *Over the air*. The gateway takes a new node for one minute.
2. Hold the button of the Core Module for **5 seconds**, until its LED blinks fast. When you let it
   go does not matter.
3. The LED stays on for 2 seconds: the node is paired. Type a name for it, `kitchen` for example,
   and press Enter.

The two agree on a key of their own while pairing, and everything they say from then on is encrypted
with it. Pair in a place you trust all the same, as with any device that has no display: the
gateway takes whichever node asks during that minute.
[The security model](security-model.md) says what exactly is protected.

## 6. Look around, change something

- The node reports at once, then whenever a value changes enough, and every 15 minutes at the
  latest.
- **2** goes to its values. Enter on a measured one shows its course; Enter on a setting changes
  it. A sleeping node takes the change with its next report: `off → on` stands there until it did.
  A click of its button makes it report at once.
- **3** goes to its shell, a command line on the node itself: `help` lists its commands.

## 7. Use the values elsewhere

Leave the gateway running and open another terminal:

```sh
tower nodes values kitchen                 # everything it has reported
tower nodes set kitchen led off            # done when the node says so
tower nodes watch --csv > kitchen.csv      # every value as it comes, for a spreadsheet
```

The gateway is an MQTT broker too, on this computer's port 1883, so anything that speaks MQTT (Home
Assistant, Node-RED, a script) can read the nodes and set them. Every node has its topics under its
address:

```sh
mosquitto_sub -h 127.0.0.1 -t 'tower/#' -v
```

[The MQTT API](cli/mqtt-api.md) lists the topics. On a computer that only serves the network,
`tower gateway --service` runs it without the screen. Other computers get access with a login and
TLS: [the gateway's options](cli/cli.md#gateway--mqtt-bridge).

## When something does not work

| What you see | What it is |
|---|---|
| `tower devices` does not list the board | A cable that only charges, or no driver: on Windows the FTDI driver ([Install](cli/cli.md#install)) |
| `Permission denied` on Linux | You are not in the group `dialout` yet ([Install](cli/cli.md#install)) |
| `in use by another program` | A port serves one program at a time, and the running gateway holds the dongle's |
| `schema mismatch` | `tower` and the board's firmware are of different releases: flash the board with the firmware of `tower`'s release |
| The window says that the node is in the list already | To pair it anew, close the window, remove the node from the list (X), then start again with P |
| The LED blinks fast, then stops, and nothing is paired | The minute was over, the gateway is too far, or the two are not on the same band (step 3): press P again, then hold the button again |
| The LED does not blink fast | The node is paired already, and its gateway answers. To move it, remove it there first (X), then hold the button |
| A node is silent (`○`) | Its batteries, or the distance. On a USB cable, `tower console` shows its log, and `node status` in its shell says whether the gateway answers it |

## Where to go next

- [The terminal screens](cli/tui.md) and [the command line](cli/cli.md) in full
- [The nodes](firmware/taf.md): every setting, and how to write a node of your own
- [The SDK](firmware/sdk.md): firmware for the Core Module in Rust, from a blinking LED on
