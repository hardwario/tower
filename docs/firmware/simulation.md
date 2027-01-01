# The radio network on the computer

`crates/sim` runs a gateway and its nodes without a board: the firmware's own source files, compiled
for the computer, over simulated hardware. Ten minutes of a network take about a second, so the cases a
bench meets once a week (a reset between two EEPROM writes, a lost acknowledgement at the end of a key
renewal) are played thousands of times, and one that fails can be played again, the same to the
microsecond.

```bash
just test -p tower-sim          # what `just check` and CI run: a dozen networks per test
just sim                        # 300 of each, with other numbers (about 3 minutes)
just sim 1000 50000             # 1000 of each, from number 50000 on
TOWER_SIM_TRACE=1 just sim 1 41 # network 41 once more, with everything that happens in it
```

## What is real and what is not

| Real: the firmware's files | Simulated: `crates/sim` |
|---|---|
| `src/radio/` with the network layer (`net/`), the SPIRIT1 driver, framing, the duty governor | The SPIRIT1 behind `radio/spi.rs`: its registers, states, FIFOs and interrupt line (`chip.rs`) |
| `src/taf/` (the node runtime), `src/storage.rs`, `src/console.rs`, `src/shell.rs`, `src/button.rs`, `src/led.rs`, the watchdog, the thermometer | What they use of `embassy-stm32` and `cortex-m`: pins, interrupts, the EEPROM, the UART, I²C with a thermometer (`hal.rs`) |
| `apps/radio_gateway.rs`, `apps/radio_button.rs`; a listening node of 20 lines (`control.rs`) | The clock, with every board's crystal off by up to 20 ppm, and the executor's sleep (`device.rs`) |
| All shared crates | The air (time on it, collisions, a stronger frame wins, signal strength) and the hosts at the cables (`world.rs`) |

No firmware code is changed or moved for this; parts that exist on the Cortex-M only (the fault
handler) carry `#[cfg(target_os = "none")]`. A change of the firmware that uses something new of
`embassy-stm32` needs its stand-in in `hal.rs`: the compiler says so in `just test`.

Every board is a process of its own (`sim-device`), so a reset is a real one: the process ends, its RAM
is lost, the EEPROM stays. The test process holds the time. It does whatever comes next, a question of a
board or an event on the air, and waits for that board's next question, so nothing depends on the
computer's speed or on the order in which processes run. (A build in the same target directory while a
long run goes replaces `sim-device` under it: a run that fails with "Broken pipe" had that. Give one of
the two a `CARGO_TARGET_DIR` of its own.)

**Not in it**, so left to the bench: how long the CPU takes for cryptography, waking from STOP, the
interrupt timing of the console's DMA, what the RAM and the stack hold, the LCD, the LED strip, the
relay, a real receiver's behaviour near its limit.

## The tests

- `tests/network.rs`: one thing at a time, each a case that was wrong once or could be.
- `tests/chaos.rs`: one to three nodes, sleeping and listening, on EU 868 or US 915. For two minutes
  frames get lost (up to half of them), boards are reset at any moment, cables come out, an attacker
  sends old frames again and, on US 915, beacons of its own, while buttons are pressed, values set and
  keys renewed. Then it is quiet, and every node has to work as it did, without being paired again.
- `tests/pairing.rs`: pairings in the same conditions. A node that works is removed at its gateway and
  paired with it again, or told to pair with a second gateway that then goes out of reach. A node that
  says "paired" works with that gateway; one whose try did not come to its end works with the one before,
  if that still has it, and otherwise pairs at the first try once it is quiet.

Rules that hold in every run, whatever happens (`Rules` in `world.rs`): no key seals two different
frames with one nonce; no frame goes out under a key that no board holds; the gateway gives no uplink
to its host twice (an attacker can have one of the last 32 taken again after a reset of the gateway,
docs/security-model.md, and no other); no board acknowledges an older frame than the last it took; no
panic, no reset by the watchdog; everything on the consoles decodes.

That the tests notice was tried by breaking the firmware on purpose (2026-12-31): a counter resumed below
its watermark, a repeated frame taken as a new one, the new key dropped or used before it is saved, the
"more to come" flag left out, a listening node's other key not tried, a pairing kept without the gateway's
word. Each is found within 60 runs. Do the same with a new test: the first version of `pairing.rs` passed
more than a thousand runs in which the gateway had refused every pairing, for it still had the node.

## A run that fails

The test prints the number of the run and what did not hold. The same number gives the same run:
`TOWER_SIM_TRACE=1 just sim 1 <number>` prints every line of every console, every frame with its
decrypted content, every reset and the attacker's frames, with the time. A change of the test's random
choices or of the firmware's timing makes another run of the same number, so a case worth keeping
becomes a test in `tests/network.rs`.

## What it found, or showed to be real

| | |
|---|---|
| 2026-12-31 | US 915: after a restart of the gateway, a sleeping node lost its first three or four uplinks (docs/firmware/radio.md, *In the product apps*) |
| 2026-12-31 | US 915: the pairing hold did nothing on a node that was looking for the hop schedule |
| 2026-12-31 | A pairing window opened right after a pairing (nodes added in a row) kept the new node from its acknowledgement: it threw its key away, and the gateway had it in its list (docs/firmware/gateway.md) |
| 2027-01-01 | US 915: one forged hop beacon kept a node from its gateway until the node's next reboot (read in the code, shown here; docs/security-model.md, risk 8) |
| 2027-01-01 | Found on the boards, measured here: in a pairing window no click of the other nodes and no command to them arrived (0 of 12); now all do |
| 2027-01-01 | US 915: with the gateway gone and several clicks still to be sent, the pairing hold did nothing (found by a review, shown here) |
| 2027-01-01 | EU 868: two nodes that answer a remote command at the same moment: one answer in 80 was cut short (5 tries a frame; 8 now, none of 400). Seen once on the bench in October and too rare to run down there |
| 2027-01-01 | US 915: with clicks waiting right after a start, a pairing hold of 5.5 s could be missed (found on a board; the test that passed had its clicks at other moments) |
| 2027-01-01 | The mains comes back, a gateway and six switches start together: the frames they lost to each other were sent again 30 s later, together again, and a lost state (a relay) after two minutes or more. On US 915 some were not heard within three minutes. Now a random wait from 3 s on, for everything the node reports (docs/firmware/taf.md, "The standard app contract") |
| 2026-12-31 | US 915, a limit and not a fault: two gateways can pass the rendezvous channel at the same moment for half an hour, and a scanning node hears neither (docs/firmware/radio.md) |
