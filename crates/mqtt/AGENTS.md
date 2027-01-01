# tower-mqtt: rules for agents

The host MQTT bridge (the engine, its threads, the embedded broker) and the client of its API, a
library shared by the `tower` CLI and TOWER Playground. Its API is
[docs/cli/mqtt-api.md](../../docs/cli/mqtt-api.md).

- **A library never prints.** A notice is a `tracing` event; an outcome the caller acts on is a
  return value with a type to match on (`bridge::StartError`, `probe::Refusal`,
  `client::ClientError`, `api::Error`, `engine::Event`). Nobody reads a log line or a message's
  text to learn what happened.
- **A library knows no front end.** No command-line flag and no environment variable is named or
  read here: what to do about an error, in the CLI's words, is `cli/src/advice.rs`.
- **The engine does no I/O** (`src/engine/`): inputs in, outputs out, the clock among the inputs. It
  is split by subject, each with its tests in `src/engine/tests/`; the threads around it are
  `src/bridge.rs`.

## MQTT and TLS

- MQTT over TLS (`src/tls.rs`) uses the platform's TLS stack through native-tls (rumqttc
  `use-native-tls`). **Never enable the rustls features of rumqttc**: their rustls
  version fails `cargo audit`.
- The embedded broker is rmqtt (`src/broker/server.rs`), a plain listener on loopback that asks every
  client for the login; its public port, TLS or plain, is our own front end (`src/broker/front.rs`) with
  the deadline and the limits. Both run on one thread with a current-thread tokio runtime
  (`src/broker.rs`), the crate's only async code.
- **A new rmqtt is read before it is taken**: what it does without being asked is what
  `src/broker/server.rs` switches off or adds, and it is young (before 1.0). The tests of `broker` say what
  has to hold.
- The embedded broker's access policy is the pure `broker::access` (loopback anonymous,
  anything else login + TLS unless clear text is asked for); change it together with its test
  matrix, docs/cli/cli.md and docs/security-model.md.
- **The MQTT API page is held against the bridge** (`src/engine/tests/contract.rs`): the
  topic table, the field tables, the JSON examples, the RPC, error and property tables and the
  limits stated in the prose of [docs/cli/mqtt-api.md](../../docs/cli/mqtt-api.md) are read out of
  the Markdown and compared with what the engine subscribes to, publishes, accepts and answers.
  Change the page and the code together: a new topic, key, op, parameter or error code needs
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
