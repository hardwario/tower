//! X25519 (RFC 7748), the one curve operation of the pairing and the renewal: a scalar
//! multiplication on Curve25519.
//!
//! Two implementations stand behind [`x25519`], picked by the target:
//!
//! - **On the module** (Arm, no operating system) x25519-cm0 by Thomas Pornin, hand-written
//!   ARMv6-M assembly (`x25519_cm0.s`, made from the upstream file by `tools/x25519_cm0.py`; MIT,
//!   `LICENSE-x25519-cm0`): 3.2 million cycles, 0.2 s at 16 MHz, and 640 B of stack. The
//!   Cortex-M0+ multiplies 32 by 32 bits into 32, so a compiler builds every product of two limbs
//!   from a library call: x25519-dalek takes 1.2 s and 2.4 KB there.
//! - **Everywhere else** x25519-dalek (the bare function), which the host tests of
//!   [`handshake`](crate::handshake) run on.
//!
//! Both do what RFC 7748 says and nothing more: the scalar is clamped, the top bit of the point
//! ignored, every value of a point taken; a point of small order gives zeros, which the caller has
//! to refuse ([`shared_secret`](crate::handshake::shared_secret) does). The time does not depend
//! on the input. The assembly was compared with x25519-dalek itself over 64,000 inputs when it
//! came in; `just x25519` runs it on an emulated Cortex-M0 against the RFC's vectors and a plain
//! reference, and `crypto_x25519_kat` on the board, with its time.

/// The base point: X25519 of a secret and this is the secret's public key.
pub(crate) const BASEPOINT: [u8; 32] = {
    let mut u = [0; 32];
    u[0] = 9;
    u
};

/// X25519 of `scalar` and the point `u`.
pub(crate) fn x25519(scalar: &[u8; 32], u: &[u8; 32]) -> [u8; 32] {
    #[cfg(all(target_arch = "arm", target_os = "none"))]
    return cm0::x25519(scalar, u);
    #[cfg(not(all(target_arch = "arm", target_os = "none")))]
    x25519_dalek::x25519(*scalar, *u)
}

#[cfg(all(target_arch = "arm", target_os = "none"))]
#[expect(unsafe_code, reason = "the function is assembly")]
mod cm0 {
    core::arch::global_asm!(include_str!("x25519_cm0.s"), options(raw));

    unsafe extern "C" {
        fn tower_x25519_cm0(dst: *mut u8, src: *const u8, scalar: *const u8);
    }

    pub(super) fn x25519(scalar: &[u8; 32], u: &[u8; 32]) -> [u8; 32] {
        let mut out = [0; 32];
        // SAFETY: the function follows the C ABI (`tools/x25519_cm0.py test` checks the registers
        // it has to keep). It reads 32 bytes at `src` and at `scalar` and writes 32 at `dst`, each
        // through `memcpy`, so at any alignment, and touches nothing else but its stack.
        unsafe { tower_x25519_cm0(out.as_mut_ptr(), u.as_ptr(), scalar.as_ptr()) };
        out
    }
}
