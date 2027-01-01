# The terminal screens

`tower` has two full-screen terminal interfaces (TUIs):

| Command | What it shows |
|---|---|
| `tower console`, or plain `tower` | One board on its USB cable: its logs, its events and its shell |
| `tower gateway` | The radio network behind a Radio Dongle: the nodes, their values, a shell on each, the MQTT traffic |

They are built from the same parts and work alike:

- The **panes are numbered**. The one with the focus has a bright frame and its number and name in
  a filled chip.
- The **bottom row lists the keys that work right now**. It changes with the pane and in a dialog;
  what does not fit is in the help (F1, or `?` outside the shell; Up and Down scroll it on a small
  terminal).
- The **mouse works** too: click a pane, a tab, a row or a key in the bottom row; the wheel
  scrolls what is under the pointer. F9 gives the mouse back to the terminal, to select and copy
  text.
- A pane that scrolls **holds still** while you read back (its corner says how much came
  meanwhile), also when you change what it shows; End follows the newest line again. A list longer
  than its pane says so on its edge (`↑ 2, ↓ 6 more`).
- **Esc goes one step back**, and the bottom row says to what. **Ctrl-C** ends what is open (a
  search, the line being typed, a dialog); with nothing open it quits.
- In the **shell**, letters are text. In the other panes they are commands (`P` pairs, `Q` quits).
  The F-keys work from every pane and leave the line being typed as it is.
- A **paste** goes into the shell's line from any pane (or into the field of an open dialog), its
  first line only. Nothing runs until you press Enter.
- A **dialog** takes its answer once it has been on the screen for a moment, so a word typed
  without looking cannot open one and confirm it.

They need a terminal of 80x24; on a small one the panes share the space as tabs. The colours are
those of TOWER Playground, dark by default; `TOWER_THEME=light` (or `dark`) chooses, and a terminal
that announces a light background gets the light ones by itself. With `NO_COLOR` set there are no
colours: the focus and the cursor are reversed text, and nothing else is told by colour alone.

## The console

```sh
tower console                 # the one connected board
tower console -d /dev/cu.usbserial-2110
tower console --reset         # restart it on connect, to see it boot
```

![The console: logs on the left, events and the shell on the right](img/console.svg)

The header names the firmware and its version (once the board has introduced itself, which it does
when it starts and when its USB is plugged in; the logs tell the two apart, "started" and "Connected
to"), says when the link is down, and shows the port with
a lamp. A board flashed from another checkout is refused with a message saying so.

| Key in the shell | What it does |
|---|---|
| Enter | Run the command |
| Tab | Complete it (the board itself knows the names and the values); again: the next candidate |
| Up, Down | The commands before |
| Ctrl-R | Search them: Up and Down go through the matches, Left or Right take one into the line, Esc gives the line back |
| PgUp, PgDn | Scroll the output |
| Ctrl-L | Clear it |
| Esc | To the logs |

| Key in the logs and the events | What it does |
|---|---|
| Tab, 1 to 3 | Another pane |
| Up, Down, PgUp, PgDn, Home, End | Scroll; End follows again |
| Space (or F5) | Hold still; nothing is lost |
| L (or F7) | Which severities the logs show |
| F, `/` | Show only the lines with a text |
| C (or F8; Shift-F8: every pane) | Clear |
| Z (or F3) | Zoom the pane, and back |
| R (or F4) | Restart the board (asks first) |
| M (or F9) | The mouse off and on |
| Esc | Back to the shell |
| Q (or F10) | Quit |

## The gateway

```sh
tower gateway                 # the connected Radio Dongle; the MQTT broker is built in
tower gateway --simulate      # no hardware: a simulated dongle with a node of each kind
```

![The gateway: nodes and radio on the left, the selected node's values and shell on the right](img/gateway.svg)

**One node is selected**, and the values and the shell are that node's. The sign before a node says
how it is doing: `●` reports as it should, `◐` is late, `○` has been silent for long (the header
counts these), `·` was not heard since the gateway started. When the selected node leaves the
network while you type a command for it, nothing is selected until you choose another one. The broker, TLS and
access options are in [cli.md](cli.md#gateway--mqtt-bridge), the scenario file of `--simulate` in
[simulate.md](../gui/simulate.md).

| Pane | What it shows |
|---|---|
| 1 Nodes | Every paired node: its name, its signal, when it was heard, how many commands wait for it (`↓2`) |
| 2 Values | What the selected node measures and reports, and below it its settings. A small graph shows the course of a measured value over its last 16 reports (since the gateway started); Enter shows it large |
| 3 Shell | A command line on the selected node. A sleeping node gets the command after its next report |
| 4 Messages | The MQTT traffic (▲ published, ▼ received); `F` shows only the selected node's |
| 5 Log | What the gateway says about its work |
| 6 Radio | The noise on the channel (quiet, busy, loud) and the frames received and sent; its lower edge explains the signs |

| Key | What it does |
|---|---|
| Tab, Shift-Tab, 1 to 6 | Another pane |
| Up, Down | Choose a node, a value (in the shell: the commands before) |
| Alt-Up, Alt-Down | In the shell: another node's |
| Tab | In a command that is begun: complete it with the newest one run before that begins the same, or with what the node's `help` listed |
| Enter | On a node: its shell. On a value: change it (a switch at once, a setting from a list or a field); on a measured one: its chart |
| P (or F2) | Pair a node |
| R (or F6) | Rename the node |
| X, Del | In the nodes: remove the node (asks first; Y removes, Enter keeps it) |
| W | What waits for the node: commands and values set; X in the list takes one back |
| K (or F4) | Show the node's radio key (asks first) |
| F (or F7) | Messages of the selected node only, with the radio's frames from and to it |
| Space (or F5) | Hold the messages, the log or the radio chart still; nothing is lost |
| C (or F8) | Clear the pane |
| Z (or F3) | Zoom the pane, and back |
| Esc | Back to the nodes |
| Q (or F10) | Quit (asks first; Ctrl-C twice does it too) |

A changed value shows an arrow to the new one (`off → on`) until the node confirms it with its
report, which a notice tells; a sleeping node takes it at its next report. In a field, what you type
replaces the value that is there; the left arrow keeps it, to change a part of it. A colour is
`#RRGGBB`. Until the node has taken a value it can be taken back (W, then X); one that it refuses, or
that cannot reach it, is told in a notice with the reason.

![The chart of a temperature over an hour and a half](img/gateway-chart.svg)

The chart holds the last 600 reports since the gateway started, and moves on while it is open; Up
and Down go on to the other measured values.

### Pairing

![The pairing dialog](img/gateway-pairing.svg)

P offers three ways. **Over the air**: hold the node's button for 5 seconds; nothing to plug in.
**By a USB cable**, either the board you plug in next or one already connected: the key goes
through the cable and never over the air. Each dialog says what to do and what is happening. A
pairing over a cable goes on when its dialog is closed; P shows it again.

## Command history

Both screens and `tower shell` share one history that survives restarts, see
[cli.md](cli.md#command-history).
