//! tower-net (`crates/net`): the hardware-free, `no_std` decision core of the TOWER radio
//! network layer's security invariants (docs/firmware/radio.md). It is not the network layer:
//! that is the firmware SDK's `tower::radio::net`, which keeps all radio, timing and EEPROM I/O
//! and delegates each accept/reject decision to the kernels here.
//!
//! The security-critical accept/reject arithmetic is here, and not in the firmware, to be tested on the
//! host (the firmware is `no_std` for thumbv6m and has no libtest): the replay rule, the TX counter's
//! reserve-ahead watermark (CCM nonce anti-reuse), the ACK a sender waits for, the FHSS beacon-epoch
//! acceptance machine, the pairing handshake with its admission and commit rules, the key renewal, the
//! reserved addresses. Each kernel is a small struct holding counters or windows whose methods take
//! "persisted value" / "elapsed time" / "received fields" as arguments and return *decisions*. (The
//! frame and its nonce are `tower-radio`'s.)
//!
//! The contracts these kernels encode are argued in docs/firmware/radio.md; see "Security model
//! (AES-128-CCM): the nonce-uniqueness argument" in its Design rationale section. In
//! particular: a CCM nonce counter is NEVER reused, even across power loss (the counter
//! resumes *at* the persisted watermark), and near u32 exhaustion the link fails **closed**.
//!
//! One kernel is about timing, not security: [`slot`], the hop-slot plan of a listening node
//! (when the hop master sends it a frame, and how the node cuts its listening around that).

#![no_std]

pub mod ack;
pub mod addr;
pub mod epoch;
pub mod handshake;
pub mod pairing;
pub mod renewal;
pub mod replay;
pub mod slot;
pub mod txctr;
mod x25519;
