//! tower-gateway (`crates/gateway`): the hardware-free, `no_std` decision core of the TOWER
//! Radio Dongle gateway FIRMWARE (`firmware/apps/radio_gateway.rs`). It is not the
//! host-side `tower gateway` radio-to-MQTT bridge, which is `tower-mqtt` (`crates/mqtt`).
//!
//! Kernels free of I/O and time sources (callers pass `now_ms` in), so the
//! logic the gateway's correctness rests on (which node records persist where, and
//! which downlink goes out on which uplink) is unit-tested on the host, exactly like
//! `crates/kv` / `crates/net` / `crates/radio`:
//!
//! * [`registry`] (the persistent node registry): the paired nodes with their keys and names,
//!   packed into **buckets** sized for one `tower-kv` value each, accessed
//!   bucket-at-a-time over the [`registry::BucketIo`] seam (EEPROM on target, RAM in
//!   tests) and never held resident; the 20 KB part cannot afford a ~1.7 KB RAM
//!   mirror next to its ~9 KB stack region. Bucketing itself is not an optimisation:
//!   `tower_kv::MAX_KEYS = 64` is a *global* cap on distinct KV keys and `NS_NET`
//!   alone holds 19 (watermark + last-seen + epoch + 16 replay lanes), so
//!   one-key-per-node would blow the budget; five records per bucket × four buckets
//!   covers the 16-peer table in 4 keys, and two more hold the new keys of unfinished renewals.
//! * [`queue`] (the RAM downlink queue): a small global pool of opaque payloads
//!   (host-built `radio::NodeCmd` envelopes), per-node FIFO, TTL expiry, and stable
//!   u16 item ids for dequeue/TX reporting. RAM-only by design: a gateway reboot
//!   drops it, which the host detects via the `Hello` session_id and re-queues.
//! * [`listen`]: when to try a listening node again that did not take its downlink.
//! * [`renewals`]: which node's link key is renewed now (one at a time, when it is known to listen).

#![no_std]

// Host tests use std collections for their in-memory BucketIo fixture.
#[cfg(test)]
extern crate std;

pub mod listen;
pub mod queue;
pub mod registry;
pub mod renewals;
