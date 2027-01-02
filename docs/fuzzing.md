# Fuzzing: coverage-guided fuzzing of the shared crates (`fuzz/`)

[cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz) + libFuzzer targets for the hardware-free
crates every TOWER end builds on: the wire protocol, the EEPROM key-value store, the shell kernels,
the radio timing / compliance / CCM logic, the security decisions of the network layer and the rules of TOWER
Playground. Each target feeds arbitrary input to the code and
asserts the properties the crate documents; a panic (a failed assertion, an overflow, an
out-of-bounds index), a hang or runaway memory is a finding.

`fuzz/` is a **standalone** package with its own workspace and its own `Cargo.lock`
(committed): the root host workspace lists it in `exclude`. It is the one part of the repo that
needs **nightly** (cargo-fuzz passes nightly-only sanitizer flags to rustc), so
`fuzz/rust-toolchain.toml` selects nightly; everything else stays on the pinned 1.101.0. The crates
under test are path dependencies, so a fuzz build always exercises the tree it sits in.

## Setup

```sh
rustup toolchain install nightly
cargo install cargo-fuzz --locked --version 0.13.2
```

## Running

From the repo root:

```sh
just fuzz kv_store            # one target, 60 s (the default)
just fuzz protocol_frames 600 # one target, 10 minutes
just fuzz-all 120             # every target in turn, 2 minutes each; stops at the first crash
```

`just fuzz` is `cargo +nightly fuzz run <target> fuzz/corpus/<target> fuzz/seeds/<target> --
-max_total_time=<seconds> -timeout=10 -create_missing_dirs=1`. libFuzzer reads both directories
and writes new interesting inputs only to the first one, `fuzz/corpus/<target>/` (git-ignored, it
grows across runs and makes later runs start deeper). Any libFuzzer flag can go after `--`, e.g.
`-jobs=8 -workers=8` for parallel runs or `-max_len=8192` for longer inputs.

The `fuzz` job of `.github/workflows/weekly.yml` runs every target for 10 minutes weekly (and on
demand, with a chosen duration) and uploads `fuzz/artifacts/<target>/` when one fails.

Other cargo-fuzz commands, from the repo root:

```sh
cargo +nightly fuzz build                        # build every target (a quick compile gate)
cargo +nightly fuzz list
cargo +nightly fuzz coverage kv_store fuzz/corpus/kv_store fuzz/seeds/kv_store  # needs llvm-tools on nightly
cargo +1.101.0 fmt --manifest-path fuzz/Cargo.toml   # the pinned rustfmt + the root rustfmt.toml
```

## The targets

| Target | Code under test | What it asserts |
|---|---|---|
| `protocol_frames` | `tower-protocol`: `FrameDecoder`, `decode_frame`, `decode_msg`, `encode_frame` | Raw mode: arbitrary bytes through one streaming `FrameDecoder`, as a host reads a serial port. Every deframed buffer: `decode_frame` follows its documented check order (length, then CRC, then schema tag, then type; `SchemaMismatch` only on a CRC-valid frame); `decode_msg` agrees with it and fails only with `Malformed` on a framing-valid frame; anything that decodes re-encodes (a too-small buffer is `Overflow`), deframes and decodes to the same value, deterministically. Nested payloads are decoded the way their consumer does (`Uplink.data` as a `NodeMsg`, a queued downlink as a `NodeCmd`, `MgmtResponse.data` as every record type). Framed mode: the fuzzer's payloads are wrapped by the real producer after a burst of line noise and a resync `0x00`, and must come through exactly as sent. |
| `protocol_radio` | `tower-protocol`: `decode_node_msg` / `decode_node_cmd`, the encoders, the management records | The input as a `NodeMsg` envelope, a `NodeCmd` envelope and the record of a management reply, of every `mgmt` type: documented errors only (`TooShort`, `SchemaMismatch { got }`, `Malformed`), every accepted value round-trips, an MTU-sized envelope always re-encodes within the MTU. The same bytes also build `NodeMsg` / `NodeCmd` values: the encoders never emit an over-MTU envelope and what they emit decodes back. |
| `protocol_table` | `tower-protocol`: `table::check`, `Description` | The input is a property table as a node describes itself with it. The check is total and agrees with the decoder; a table that passes has one form only (written again it is the same bytes, so a fingerprint means one table), and holds what its readers count on: names that are topic levels, no two alike, a range that is one, a unit that prints, a default for every setting and for nothing else. |
| `kv_store` | `tower-kv` over an in-memory 6 KiB EEPROM (and a 512 B one, for many flips per input) | Starting from a blank part, a raw image (which `init` must format empty) or a corrupted store, then `set` / `delete` / `compact` (plain and `_with`), `maintain` slices, `wipe`, reads, reboots, byte corruption and **power cuts** at the STM32L0 data EEPROM's granularity (the Nth write is split into the HAL's word and byte programs, the programs before the cut land, the whole aligned word of the torn one is left as it was, erased or garbled, and every later write fails until the reboot). An independent reader of the documented on-EEPROM format checks every transition: a completed op has exactly its documented effect on every key, a refused one none, a cut one leaves the state before or after it (a wipe is all or nothing: no torn mix, no resurrected or phantom key), `init` and reboots preserve the content (and format anything uninitialized empty, in at most four word writes), the codec's own reads agree with the image, it never addresses past `capacity` and writes only whole words at word-aligned offsets, deleting an absent key writes nothing, a `maintain` slice keeps its word budget. From a blank part, `Full` / `TooManyKeys` must be justified by the live set and the generation only grows. |
| `shell_kernels` | `tower-shell`: `parse_addr`, `xorshift32_nonzero`, `Window`, `common_prefix`, `CompletionBudget` | `parse_addr` on arbitrary UTF-8 and lossily decoded bytes matches an independent implementation of its grammar, accepted literals re-parse from their canonical forms; the PRNG never yields 0. The shell's re-run pagination loop over a stable stream reassembles it exactly, every pass captures exactly its documented byte range within `cap`; over a stream that drifts between passes it never splits a char and terminates. `common_prefix` is the longest char-boundary common prefix. The completer's budget really fits: the actual postcard encoding of the admitted `ShellCompletions` stays within `used()`, and at `MAX_PAYLOAD` it fits one console frame. |
| `radio_kernels` | `tower-radio`: `DutyGovernor`, `frame_toa_ms`, `hop_channel`, `ccm::Ccm` | The duty governor under any refill / consume sequence matches a wide-integer model of its arithmetic and never spends more than its cap plus the duty share of the time credited (EU duty / FCC §15.247 dwell). `frame_toa_ms` is the exact ceiling for any length (saturating, never wrapping low) and monotonic. `hop_channel` is a perfect permutation for any seed, identical in every cycle (§15.247 spacing), for N = 80 and edge sizes. CCM agrees byte for byte with RustCrypto's `ccm` (ciphertext and tag), opens exactly what the reference opens (every single-bit tamper is refused), and the key-check value is `AES_K(0)`. |
| `net_kernels` | `tower-net`: `TxCounter`, `ReplayLane`, `assign_lane`, `handshake`, `renewal` | A sender under any order of transfers, reboots, failed watermark writes, power cuts before or after one, a lost record and a key taken over with a counter floor never hands out a counter twice (it is the CCM nonce), and a floor it accepted holds across every reboot. A receiver under fresh frames, replays of recorded ones, reboots and torn records accepts nothing twice in one boot, and less than one persist period of accepts is open again after a reboot, however many came before. `assign_lane` matches a reference written from its documentation. The pairing handshake: both ends agree on the key and accept each other's tag, any other public key or address the gateway heard ends in another key and a refused tag, and no received tag but the right one verifies. The key renewal: the same from payload to payload, nobody without the node's present key gets the new one, and any bytes are no message or one that encodes back to them. It found two faults on its first day (2026-12-30): a receiver that restarted before every 32nd accept never stored its lane, and a floor counted as stored after the boot's own watermark write had failed. |
| `rules_engine` | `tower-rules`: `Engine`, the rules as JSON | A few rules about two nodes, and what then happens: values, events, nodes lost and removed, and the time, which ticks, jumps, is set back and has a summer. A rule starts once for one input at the most, never while it is turned off, and is done again after its pause at the earliest; a rule for a time of day starts when that time of an allowed day goes by, and only then; one for a value only while the value is so, or within its slack; what is set follows from the rule and from what the node said or was asked for. The same rules given again change nothing, and a rule is the same after a way through `rules.json`. |

`src/lib.rs` holds the protocol oracles shared by the three protocol targets.

## Adding a seed

Seeds live in `seeds/<target>/`, one input per file; libFuzzer only reads them. Keep them few and
small, each reaching something the others do not.

- `protocol_frames`: a leading mode byte, then the stream: an even byte followed by raw wire bytes
  (whole COBS frames ending in `0x00`, e.g. from a capture of a real console), or an odd byte
  followed by `[type index][seq lo][seq hi][noise len][payload len][payload]` chunks.
- `protocol_radio`: the raw bytes of a radio envelope (`RADIO_TAG`, 2 bytes LE, then the postcard
  body) or of one management record.
- `protocol_table`: the raw bytes of a table.
- `kv_store`, `shell_kernels`, `radio_kernels`, `net_kernels`, `rules_engine`: structured inputs decoded by
  `arbitrary`, so they are not written by hand. Run the target, pick a file from `corpus/<target>/` that reaches the
  behaviour you want (`cargo +nightly fuzz fmt <target> <file>` prints it as a Rust value), and
  copy it into `seeds/<target>/`.

The protocol targets' seeds are made, not kept: `fuzz/examples/seeds.rs` writes a frame, an
envelope, a record and a table of every kind into `corpus/` with the crate's own encoders, and
`just fuzz` runs it first (`just fuzz-seeds` alone). Stored ones would carry the schema tags of the
tree that built them, and read as `SchemaMismatch` after the next change of the wire. A new message
type goes into that file.

## From a crash to a regression test

1. Reproduce: `cargo +nightly fuzz run <target> fuzz/artifacts/<target>/crash-<hash>`.
2. Minimize: `cargo +nightly fuzz tmin <target> fuzz/artifacts/<target>/crash-<hash>` (writes
   `minimized-from-<hash>` next to it).
3. Read it: `cargo +nightly fuzz fmt <target> <minimized file>` prints the decoded input (the op
   sequence, the image, the value) for the structured targets.
4. Write a **unit test in the owning crate** that replays the minimal scenario with plain code,
   no fuzzer (the crate's own test style; see `crates/kv`'s
   `corrupt_mid_log_record_never_resurrects_the_tail` or `crates/radio`'s
   `frame_toa_total_for_any_length`). Watch it fail, fix the crate, watch it pass:
   `cargo test -p <crate>` at the repo root is the gate CI runs.
5. Re-run the artifact against the fixed tree, then fuzz the target again for a while. Optionally
   copy the minimized input into `seeds/<target>/` so every future run replays it first.
