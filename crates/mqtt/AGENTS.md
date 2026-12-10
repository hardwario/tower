# tower-mqtt: rules for agents

The host MQTT bridge (`tower gateway`'s engine, threads and embedded broker, the RPC client of
`tower nodes` / `tower net`), a library shared by the `tower` CLI and TOWER Playground. Its API
is [docs/cli/mqtt-api.md](../../docs/cli/mqtt-api.md); its place in the host side,
[docs/architecture.md](../../docs/architecture.md).

- **A library never prints.** A notice is a `tracing` event (the CLI shows it as `[tower]
  <message>`, keep its text as the CLI's users read it); an outcome the caller acts on is a
  return value (`gateway::Refusal`, `StartError`), which the CLI maps to its exit codes.

## MQTT and TLS

- MQTT over TLS (`src/tls.rs`) uses the platform's TLS stack through native-tls (rumqttc
  `use-native-tls`). **Never enable the rustls features of rumqttc/rumqttd**: their rustls
  versions fail `cargo audit`.
- rumqttd is built without TLS: the embedded broker's TLS port is our own front end
  (`src/tls_front.rs`, the crate's only async code, a current-thread tokio runtime on its
  own thread), which handshakes under a deadline with capped slots and proxies to a plain rumqttd
  listener on loopback (rumqttd's own TLS listener handshakes inside its accept loop, so one
  stalled peer blocks every client). Every rumqttd listener (the one behind the front end, the
  bridge's own) enforces the same login.
- The embedded broker's access policy is the pure `mqtt::broker_access` (loopback anonymous,
  anything else login + TLS unless `--broker-allow-plaintext`); change it together with its test
  matrix, docs/cli/cli.md and docs/security-model.md.
- **The MQTT API page is held against the bridge** (`src/engine/tests/contract.rs`): the
  topic table, the field tables, the JSON examples, the RPC, error and property tables and the
  limits stated in the prose of [docs/cli/mqtt-api.md](../../docs/cli/mqtt-api.md) are read out of
  the Markdown and compared with what the engine subscribes to, publishes, accepts and answers.
  Change the page and the code together: a new topic, key, op, parameter or error text needs
  its row on the page (and a new op its case in the test), or the test names what is missing. A
  change a subscriber would notice also bumps `payload::SCHEMA`.

## Checks

From the repo root (`just check` runs every gate):

```sh
cargo clippy -p tower-mqtt --all-targets -- -D warnings
cargo test -p tower-mqtt         # the engine, the contract test, the TLS tests; no hardware
```

The TLS tests mint a throwaway CA and identities at test time and talk only to localhost. Linux
needs `perl` + `make` + a C compiler for the vendored OpenSSL.
