# tower-hub: rules for agents

The headless service of the host side: what TOWER Playground runs behind its window (and later
`tower` headless, D26). Its work is in [TASKS.md](../../TASKS.md) (T40 onwards).

- **A library never prints.** A notice is a `tracing` event (the app writes them to its log); an
  outcome the caller acts on is a return value (a start error, a refusal), never a log line the
  caller would have to parse.
- **No Tauri, no UI.** Nothing here depends on the app; what the window needs reaches it through
  the `Observer` and the service's handle. A type the IPC carries is plain data with serde.
- **One path.** A front end reaches the running service only through `ServiceHandle`: add a
  call there, never a second way in (no public function beside it that needs the service, no
  `Deref` on `Service`). Every call that needs the hub thread goes through the handle's one
  private `ask`: don't build a reply channel anywhere else. The gateway is asked only with a
  `tower_mqtt::api::Request`, the typed request of every client, which holds its name, its params
  and its answer time; never with an op name as a string.
- **One error.** Every call of the handle answers `Result<_, tower_hub::Error>`; a new failure
  is a variant with its `code()`, never a `String` or an error type of its own. The codes are
  the window's (`errors.<code>`): don't rename one. A stopped service answers `Error::Stopped`
  from every call.
- **The owners.** `Service` owns the run and nothing else does: it is not `Clone`. A
  `ServiceHandle` keeps nothing running and holds no lock. The hub thread is the state's only
  writer and owns the data folder's lock, the link, the gateway's answers still owed and the API
  server: a reply channel is answered or dropped on every path, never parked where the hub
  thread's end would not drop it (the server's field drops after the owed answers, so an answer
  of `Stopped` still reaches its client). The supervisor and the link get a sender and a stop
  flag, never the state. There is one stop flag (`ServiceState::stopped`), set by the hub
  thread's guard.
- **The Observer runs on the hub thread.** A callback returns soon and never calls a request of
  the handle (a debug build panics on it, a release build would hang).
- **The MQTT API is the data path.** What the service shows and acts on comes from the broker as
  a client (the topics of [docs/cli/mqtt-api.md](../../docs/cli/mqtt-api.md), parsed with
  `tower_mqtt::topics` and `tower_mqtt::payload`), never from the gateway engine's private event
  feed: anything the app can do, an outside tool can do too. The supervisor reads only what the
  broker cannot carry (the start, a refusal, the device's log lines). So a call that waits for a
  node (a shell line, a set's confirmation) waits on the caller's thread: it publishes through
  the handle and reads the answer from the MQTT feed, with a bounded wait that ends at the stop
  flag. Don't give the hub thread a new kind of owed answer for what the feed already carries.
- **MCP is one more front end, in three layers.** `api` (HTTP: the server, the access policy)
  uses `mcp` (JSON-RPC without I/O, which sees the tools only through its `Tools` trait), which
  the tools in `mcp/tools` implement; `api::Server::start` is the one place that puts them
  together, and otherwise a layer uses only the one below it. The hub thread holds the server as
  an `api::Host`, which follows the settings. A tool calls the `ServiceHandle`
  and the crate's public types only, as the app does, never the hub's internals, so it checks
  what the app checks. A new tool is a variant of `Tool` (its definition, its typed arguments
  and its run are exhaustive matches) with its `Effect`: one that changes anything is control,
  listed only with `settings.api.allow_control`. It goes into `docs/mcp.md` and, when it can,
  into the scenario of `tests/mcp.rs`. The server never waits for a tool call when it stops.
- **The rules run on the hub thread** (`rules.rs`; the engine is `tower_rules`, pure): every state, event and lost
  node goes into it as it comes, a tick about once a second, and what it says goes out as a `set` like anybody
  else's, never waiting for the node. What can be a rule is checked when it is saved, against the nodes' property
  tables. A new trigger, condition or action is a variant in `tower_rules::spec` with its tests in the engine, and
  a row in `docs/rules.md`.
- **The history has a thread and a file of its own** (`history.rs`, SQLite): the hub thread hands it what came and
  never waits for the disk; who asks it something waits on their own thread.
- **Node-RED is a child of the service** (`flows`): one thread, the `Keeper`, starts it, reads what it says and
  ends it; the hub thread only tells it what should run (`sync_flows`, after every change of the settings, the
  gateway or the broker) and takes over its state. Our program around it, `gui/node-red`, gets everything
  through its standard input and ends when that closes: no secret on a command line or in the environment it
  starts with, and no way for it to outlive the app. What may reach it is `guard.ts`: a new address there needs a
  case in `tests/flows.rs` and a line in `docs/security-model.md`, 4.4.2.
- **The data folder is shared with the CLI** (`tower_host::paths`): `settings.json` is saved
  atomically with mode 0600 and keeps keys it does not know; one instance per folder holds
  `tower.lock`, from `Service::start` until its hub thread ended (`shutdown` waits for that, a
  drop does not).
- No backward compatibility while TOWER has no users: `settings.json` has no upgrade ladder (a
  file of another version loads field by field).

## Checks

From the repo root (`just check` runs every gate):

```sh
cargo clippy -p tower-hub --all-targets -- -D warnings
cargo test -p tower-hub          # tempfile data folders; no hardware
just gui flows-test              # the real Node-RED as the service runs it
```
