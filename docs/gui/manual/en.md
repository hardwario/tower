# TOWER Playground

## Start here

TOWER is a kit of small boards that measure, switch and talk to each other by radio. Two of them are enough to begin:

- The **Radio Dongle**, a USB stick, is the **gateway**. It stays in this computer and hears everything the others say.
- A **Core Module** is a **node**: a thermometer, a button, a motion detector, a switch. It runs on batteries and needs a cable only to get its firmware.

The way to your first values takes a few minutes:

1. Plug the Radio Dongle into USB and open [Devices](#devices). If the board says that it waits for firmware, click **Install the gateway**. Once it runs, the menu says **Gateway online** at the bottom.
2. Plug in the Core Module and click **Choose firmware**. What it should be depends on the modules you put on it; the app says which one needs what.
3. Click **Pair**, give the node a name and confirm. The two agree on a key of their own, so nobody else can read or send anything in your network.

![A Core Module and what it can be](img/firmware.en.webp)

The node appears on the [Dashboard](#dashboard) with its first values. Unplug it, give it batteries and put it where it belongs.

No boards yet? **Try the demo** on the [Dashboard](#dashboard) shows the app with a small home of simulated nodes.

> In the United States and Canada TOWER uses another radio band, 915 MHz. Change it before you pair the first node: in [Nodes](#nodes) open **Gateway** and choose **Change the radio band**. A node gets the band with its first pairing over the cable.

## Dashboard

Every node has a card here: how it is, what it measures now with a line of the last hours, and what can be switched. Nothing has to be set up; a node that you pair makes its own card.

![The Dashboard with five nodes](img/dashboard.en.webp)

- The hours at the top say how far back the small charts go. On the first day they grow with what has been measured.
- All charts move together: drag one to look further back, and press **Now** to return. More about it is under [History](#history).
- The arrows under a chart make it as large as the window.
- A click on the name opens the page of the [node](#nodes).
- **Arrange** puts the cards in the order you want and hides those you do not need.
- A dot on the icon says how the node is: green reports as it should, yellow missed two of its regular reports, red missed four. Grey was not heard since the gateway started: until it is, its values are the last ones from the [history](#history).

Below the cards is what happened last: buttons, motion, a board that was turned.

## Nodes

The list of the gateway and its nodes. A click on a row opens it.

![The list of the gateway and its nodes](img/nodes.en.webp)

### Pair a node over the air

A node needs the cable only for its firmware, which a new board gets on [Devices](#devices). To join it does not:

1. Click **Pair a node**. The gateway takes a new one for two minutes.
2. Hold the button on the Core Module for **5 seconds**, until its LED blinks fast. When you let it go does not matter.
3. The LED stays on for 2 seconds: it is paired. Give it a name.

![The three steps of pairing](img/pairing.en.webp)

Pair in a place you trust: as long as the gateway waits, it takes whichever node asks. A node that is in the list already has to be removed first.

### The page of a node

- **Overview**: its values, the controls, a chart, what happened at it, and when a relay was on.
- **Settings**: how often it measures, what is worth a report, how its button behaves. The node keeps them in its memory.
- **Commands**: its command line, over the radio. `help` lists what it knows.
- **About**: its address and firmware, a new key, its removal.

![The page of a node](img/node.en.webp)

### The thermostat's program

In the mode **Program** a thermostat follows a week that it keeps in its memory. On **Commands**, `thermostat program` prints it, and `thermostat point workdays 6:30 21` sets 21 °C from half past six on workdays. A temperature that you set by hand holds until the program changes it.

### Why a change takes a while

A node on batteries sleeps between its reports and listens for a moment after each of them. So a change you make waits for it, 15 minutes at the longest. A click of the node's button makes it report at once. A node that is powered, such as a relay, listens all the time and takes a change immediately.

## Rules

A rule says what should happen by itself: **when** something comes, **only if** something holds, **then** do this.

![The list of rules](img/rules.en.webp)

- **When** can be an event (a click, motion), a value that rises above or falls below a limit, a change, a node that went silent, or a time of day.
- **Only if** is optional: a time of day, or the value of any node. All the conditions have to hold.
- **Then** is one step or more: set something at a node, wait, or tell you. "On, wait 5 minutes, off" with motion keeps a light on for 5 minutes after the *last* motion.

Under **More precisely** you can ask that a value stays over the limit for some time, and that the rule does not run too often.

The ideas offered for a new rule are made for the nodes you have. **Run now** in the menu of a rule tries what it does, whatever its conditions say. The log below the rules says what each of them did, and why one was left out.

Rules run while TOWER Playground is open. For anything more, such as a message to a phone, a web service, or your own logic, there are [Flows](#flows).

## Flows

Node-RED, the well-known editor in which blocks are connected into flows, comes with the app. Turn it on here; the first time takes up to a minute and about 250 MB of the disk.

- Everything your nodes say comes in with a block **mqtt in**, and what you want them to do goes out with **mqtt out**. The first flow shows how.
- The menu of the editor has more to start from: **Import**, **Examples**, **tower-playground**.
- Press **Deploy** to make your changes run.
- A flow can have a page of its own with charts and buttons: that is the **Dashboard** at the top.

Flows run for as long as the app does, whichever page is open.

## History

Everything that the nodes measure and report is kept on this computer. Choose the time and the nodes to compare; each quantity has its chart with a line for each node.

![A chart of five nodes on the page History](img/history.en.webp)

- Move over a chart to read the values of one moment.
- Drag a chart to move in time, all the way to where the history begins. **Now** returns.
- Zoom with a pinch, or with the mouse wheel while you hold Ctrl (⌘ on a Mac). Drag with Shift to choose a part.
- The arrows in the corner make a chart as large as the window; Esc closes it.
- Click **min**, **mean** or **max** to draw it as a line.
- From the keyboard: the arrows read the values, `+` and `-` zoom, Shift with an arrow moves, `0` returns.
- **Signal**, the last chart, is how strong the gateway heard each node: look there when a line has holes.
- **Events** lists what happened, day by day.
- **Export** saves what is shown, or everything, as a CSV file for a spreadsheet.

How long the history is kept is in the [Settings](#settings).

## Messages

Under all of this is MQTT, the common language of home automation: each value has a **topic**, and every program that knows the topic can read it. This page shows the messages as they go by.

![Messages going by](img/messages.en.webp)

- Filter by words, by a node's name, or by an MQTT filter such as `nodes/+/state/#`.
- **Pin** a topic to keep its last message at the top.
- **New message** publishes one: a value to a topic with `set` in it, such as `tower/nodes/0x0000ab14/set/power-relay`, changes it at the node.
- **Radio noise** adds what the gateway measures on its channel twice a second. It is off, so that the rest can be read.
- **Export** writes what is shown into a file in your Downloads.

## Devices

The TOWER boards plugged into this computer. Each says what it is and what it needs next: firmware, an update, or a gateway to pair with. The big button is the next step; the others are behind the dots.

![Two Radio Dongles and two Core Modules](img/devices.en.webp)

**Changing the firmware** takes up to a minute. A node keeps its pairing and its settings. The firmware comes with the app, so the two always fit together. The Radio Dongle is updated the same way: the gateway pauses for that minute and your nodes stay paired with it. To install firmware you have built yourself with the [SDK](https://github.com/hardwario/tower/blob/main/docs/firmware/sdk.md), choose **A file of your own** below the list.

### The first Core Module

The first Core Module (r1) has two buttons and a USB socket of its own. The app gets it ready for new firmware by itself. Only when it runs something else than TOWER firmware, do it by hand: hold **BOOT**, press and release **RESET**, release **BOOT**.

### When a board is not listed

- Try another cable: many only charge.
- On Linux your user has to be in the group `dialout`, and a Core Module r1 needs a udev rule.
- On Windows a Core Module r1 needs the WinUSB driver for its bootloader; the program Zadig installs it.

## Console

What a board on USB has to say: above its log as it runs, below its command line. It is the place to look when a board does not do what it should, or when you write firmware of your own.

![The console of a push button](img/console.en.webp)

- **Tab** completes a command, the arrow up brings back what you sent.
- **Restart** shows the start of the board from the first line.
- The gateway goes on working while its console is open.

## Connect

How other programs use your nodes:

- **MQTT broker**: the address for any program that speaks MQTT, and the topics of each node ready to copy. The broker runs without a Radio Dongle too, for example for TOWER Bridge.
- **Home Assistant**: connect it to the broker, and it finds your nodes by itself, also those you add later. On another computer it needs the broker open to the network, and this computer's address, which the page then says.
- **AI assistants**: Claude and others can look at your network, and with your permission change it. Then you can just say what you want: *"When somebody moves in the hall after dark, turn on the light for five minutes"* becomes a [rule](#rules).

Only programs on this computer can connect at first. To let others in, change **Who can connect to the broker** in the [Settings](#settings).

## Settings

- **Gateway**: the Radio Dongle in this computer, or a gateway that runs elsewhere (`tower gateway`), which this app then only connects to.
- **Who can connect to the broker**: this computer, or the network. On the network the broker needs a login, and a certificate if the messages are to be encrypted.
- **Notifications**: what you are told about by the system while you work in another window.
- **History and messages**: how long they are kept, and where.
- **Open at login**: the app starts with the computer. Without it the gateway, the rules and the history wait until you open it.
- **Look for a newer version**: once a day. You get a link; nothing is installed by itself.

### From the keyboard

**⌘1** to **⌘9** open the pages in the order of the menu, **⌘,** opens the settings; on Windows and Linux hold **Ctrl** instead. **F1** opens the chapter of this manual about the page you are on. While you write in the editor of Flows, the keys are its own.

## When something does not work

| What you see | What to do |
|---|---|
| The gateway is not online | Is the Radio Dongle plugged in? The [Dashboard](#dashboard) says what it needs. |
| Another program holds the Radio Dongle | Close `tower gateway`, `tower console` or a terminal that has it open. The app tries again by itself. |
| The LED blinks fast, then stops, and nothing is paired | The time was over, the gateway is too far, or the two boards are not on the same radio band. Try again closer. |
| The LED does not blink fast | A new board has no firmware yet: give it some on [Devices](#devices). Otherwise the node is paired already and its gateway answers. Remove it there first, then hold the button again. If that gateway is gone: restart the node, press the button within 3 seconds of the short flash of its LED, and let go when the LED blinks. |
| A node is silent | Press its button: a node that works reports at once. If it does not, its batteries are flat, or the gateway is out of reach: **About** on its page shows how its signal went. On USB, its [Console](#console) says whether the gateway answers it. |
| The MQTT broker could not start | Another program uses its port, often Mosquitto. Close it, or change the **Port** in the [Settings](#settings), under **More**. |
| A value does not change at once | The node sleeps until its next report. Click its button. |
| A board "from another version" | Install the firmware that belongs to this app on [Devices](#devices). |

## Glossary

- **Node**: a board that measures or switches and talks by radio.
- **Gateway**: the Radio Dongle, which connects the nodes to this computer.
- **Pairing**: how a node and a gateway agree on the key they will use.
- **Firmware**: the program in a board. It decides what the board is.
- **Broker**: the post office of MQTT; programs send it messages and ask for those they want. This app has one inside.
- **Topic**: the address of a message, such as `tower/nodes/0x0000ab12/state/humidity`.
- **Report**: what a node sends. When a value changes enough, and regularly, every 15 minutes unless you change it.
