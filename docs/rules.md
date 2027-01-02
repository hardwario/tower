# Rules

A rule of TOWER Playground says what should happen by itself: **when** something comes, **only if** some things
hold, **then** do this. This page says exactly what each part means; how to make one is in
[the manual](gui/manual/en.md#rules), and the form it is made with in [the design](gui/design.md).

Rules run in the app's service (`crates/hub`) while the app is open, whichever page is shown. The engine
(`crates/rules`) has no I/O and no clock of its own: what the nodes say and what time it is goes in, what to do
comes out, so every case below is a unit test. What a rule cannot say (a web service, a script, a message to a
phone, more than one path) is a flow: [Flows](gui/flows.md).

## When

| `kind` | It starts the rule when | Good to know |
|---|---|---|
| `event` | something happened at a node: a button was clicked, somebody moved | `value`: this one only (`click`), or `null` for any. `times` and `within_ms`: that many within that time, such as three clicks in two seconds. A message that came twice counts once |
| `becomes` | a value **became** so: rose above 26 °C, turned on | The first value after the start says how things are, not that they changed, so a rule never starts because the app did. `for_ms`: only if it stays so for that long. `slack`: a number has to go that much back before it can become so again |
| `changes` | a value is another one than before | A rule cannot wait for a change that it makes itself (by `toggle` or `add`) unless it has a pause: it would start itself for ever, so it is not saved |
| `silent` | a node has missed four of its regular reports | The same as *Silent* on the Nodes page |
| `time` | a time of day comes, on the chosen days | `days`: a bit for each day, Monday the lowest. A computer that slept over it starts the rule if it wakes within 5 minutes, and leaves it out otherwise. Where the clock changes: a time that is skipped in spring comes the moment the clock goes on, and one that comes twice in autumn counts once |

## Only if

All conditions have to hold at the moment the rule starts; for "one of them" there are two rules.

| `kind` | It holds when |
|---|---|
| `value` | a value `is`, `is_not`, is `above` or `below` another. A value that the node has not said yet does not hold |
| `time` | it is between two times of day. From 22:00 to 6:00 goes over midnight, and belongs to the day on which it began |

## Then

The steps are done in their order.

| `kind` | What it does |
|---|---|
| `set` | Sets a control or a setting of a node: to a `value`, to the opposite (`toggle`), or by so much (`add`, which stops at the end of the scale). The last two need the present value: while it is not known, nothing is sent and the log says so. Several in a row count from what was asked for last, not from what the node has said by then |
| `wait` | What follows is done this much later. **The same rule started again begins from the start**: "on, wait 5 minutes, off" keeps the light on for 5 minutes after the last motion |
| `notify` | Tells the user, in the window and in the system's notifications. Without a text it says what happened |

`pause_ms`: what would start the rule sooner than this after its last run is left out.

**Run now** does the steps at once, whatever the rule waits for, its conditions and its pause aside, and also when
it is turned off. While the gateway is not there, a rule that has begun waits before its next step and goes on
once the gateway is back; nothing starts meanwhile.

A `set` is the same as one made by hand: it goes over MQTT, a listening node takes it at once and a sleeping one
after its next report. Two rules that set the same thing both do, in the order of the list. A rule that sets what
another rule waits for starts that one, and two that start each other go round for as long as each of them
changes something: give one of them a pause.

## The log

*What the rules did* on the page, the newest 500 lines, kept while the app runs: every start with the condition
that stopped it or the pause, each value set, what was not set and why, what the user was told. A line keeps the
rule as it was then, so it still says what happened after the rule was changed or deleted.

## The file

`rules.json` in the data folder, saved by the app. It can be read, copied and kept; change it while the app is
closed. A rule in it that cannot be read is left out, and the file as it was stays beside it.

```json
{
  "version": 1,
  "rules": [
    {
      "id": "r-5f0c2a11",
      "name": "Light in the evening",
      "enabled": true,
      "when": { "kind": "event", "addr": "0x0000ab11", "prop": "motion", "value": null, "times": 1, "within_ms": 0 },
      "only_if": [{ "kind": "time", "from": { "hour": 18, "minute": 0 }, "to": { "hour": 23, "minute": 0 }, "days": 127 }],
      "then": [
        { "kind": "set", "addr": "0x0000ab14", "prop": "power-relay", "to": { "value": true } },
        { "kind": "wait", "ms": 300000 },
        { "kind": "set", "addr": "0x0000ab14", "prop": "power-relay", "to": { "value": false } }
      ],
      "pause_ms": 0
    }
  ]
}
```

A node is meant by its address, as its name may change, and a property by its name in the
[MQTT API](cli/mqtt-api.md). When a rule is saved and turned on, the app checks it against what the nodes say
they can do: the node is there, the property exists, can be set, and takes the value. A node removed later stops
its rule, which says so; the same node paired again makes it work again.

An AI assistant that may change things makes rules too: `save_rule` of the [MCP server](mcp.md) takes the same form.
