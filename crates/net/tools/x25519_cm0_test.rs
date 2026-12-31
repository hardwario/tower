//! The bare-metal half of `x25519_cm0.py test`: runs `src/x25519_cm0.s` on an emulated Cortex-M0.
//!
//! Reads (scalar, point) pairs from `in.bin` over ARM semihosting (the debugger's file calls,
//! which QEMU answers), writes the results to `out.bin` and prints one line. The script builds it
//! with `rustc` alone and compares the results: this program knows no right answer. What only the
//! inside can see it checks itself: the registers the ABI says a function keeps (r4 to r11, r9
//! too), and the stack it takes.
//!
//! The functions of the field arithmetic get inputs of their own, `field.bin` and `field-out.bin`:
//! a carry that is lost once in 2^96 values never shows in a whole multiplication.

#![no_std]
#![no_main]

use core::arch::{asm, global_asm};

global_asm!(include_str!("../src/x25519_cm0.s"), options(raw));

// `checked_x25519(dst, point, scalar)`: the call with a known value in each of r4 to r11; 0 if
// they are all there afterwards.
global_asm!(
    ".section .text.checked_x25519, \"ax\", %progbits",
    ".global checked_x25519",
    ".thumb_func",
    "checked_x25519:",
    "push {{r4-r7, lr}}",
    "mov r4, r8",
    "mov r5, r9",
    "mov r6, r10",
    "mov r7, r11",
    "push {{r3, r4-r7}}", // r3: keeps the stack at 8 bytes
    "movs r3, #48",
    "mov r8, r3",
    "movs r3, #49",
    "mov r9, r3",
    "movs r3, #50",
    "mov r10, r3",
    "movs r3, #51",
    "mov r11, r3",
    "movs r4, #44",
    "movs r5, #45",
    "movs r6, #46",
    "movs r7, #47",
    "bl tower_x25519_cm0",
    "movs r0, #44",
    "eors r0, r4",
    "movs r1, #45",
    "eors r1, r5",
    "orrs r0, r1",
    "movs r1, #46",
    "eors r1, r6",
    "orrs r0, r1",
    "movs r1, #47",
    "eors r1, r7",
    "orrs r0, r1",
    "movs r1, #48",
    "mov r2, r8",
    "eors r1, r2",
    "orrs r0, r1",
    "movs r1, #49",
    "mov r2, r9",
    "eors r1, r2",
    "orrs r0, r1",
    "movs r1, #50",
    "mov r2, r10",
    "eors r1, r2",
    "orrs r0, r1",
    "movs r1, #51",
    "mov r2, r11",
    "eors r1, r2",
    "orrs r0, r1",
    "pop {{r3, r4-r7}}",
    "mov r8, r4",
    "mov r9, r5",
    "mov r10, r6",
    "mov r11, r7",
    "pop {{r4-r7, pc}}",
);

// The field's functions follow no ABI (they use every register but r9), so each gets a wrapper.
global_asm!(
    r#"
    .macro WRAP name
    .section .text.field_\name, "ax", %progbits
    .global field_\name
    .thumb_func
field_\name:
    push {r4-r7, lr}
    mov r4, r8
    mov r5, r10
    mov r6, r11
    push {r4-r6}
    bl \name
    pop {r4-r6}
    mov r8, r4
    mov r10, r5
    mov r11, r6
    pop {r4-r7, pc}
    .endm
    WRAP gf_add_inner
    WRAP gf_sub_inner
    WRAP gf_mul_inner
    WRAP gf_sqr_inner
    WRAP gf_mul_a24_inner
    WRAP gf_normalize_inner
    WRAP gf_inv_inner
    "#,
    options(raw)
);

type Field = unsafe extern "C" fn(d: *mut u32, a: *const u32, b: *const u32);

unsafe extern "C" {
    fn field_gf_add_inner(d: *mut u32, a: *const u32, b: *const u32);
    fn field_gf_sub_inner(d: *mut u32, a: *const u32, b: *const u32);
    fn field_gf_mul_inner(d: *mut u32, a: *const u32, b: *const u32);
    fn field_gf_sqr_inner(d: *mut u32, a: *const u32, b: *const u32);
    fn field_gf_mul_a24_inner(d: *mut u32, a: *const u32, b: *const u32);
    fn field_gf_normalize_inner(d: *mut u32, a: *const u32, b: *const u32);
    fn field_gf_inv_inner(d: *mut u32, a: *const u32, b: *const u32);
}

/// In the order of the script's `FIELD`.
const FIELD: [Field; 7] = [
    field_gf_add_inner,
    field_gf_sub_inner,
    field_gf_mul_inner,
    field_gf_sqr_inner,
    field_gf_mul_a24_inner,
    field_gf_normalize_inner,
    field_gf_inv_inner,
];

unsafe extern "C" {
    fn checked_x25519(dst: *mut u8, point: *const u8, scalar: *const u8) -> u32;
}

/// One semihosting call.
fn host(op: u32, arg: u32) -> u32 {
    let result;
    // SAFETY: a breakpoint QEMU takes as a request; it reads and writes what `arg` points to.
    unsafe { asm!("bkpt 0xAB", inout("r0") op => result, in("r1") arg) };
    result
}

const SYS_OPEN: u32 = 0x01;
const SYS_WRITE0: u32 = 0x04;
const SYS_WRITE: u32 = 0x05;
const SYS_READ: u32 = 0x06;
const SYS_EXIT: u32 = 0x18;

fn call3(op: u32, a: u32, b: u32, c: u32) -> u32 {
    let args = [a, b, c];
    host(op, (&raw const args) as u32)
}

/// Prints `line` (it ends with a 0) and leaves the emulator.
fn exit(line: &[u8], ok: bool) -> ! {
    host(SYS_WRITE0, line.as_ptr() as u32);
    host(SYS_EXIT, if ok { 0x2_0026 } else { 0x2_0024 });
    loop {}
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    exit(b"panic\0", false)
}

#[unsafe(no_mangle)]
extern "C" fn fault() -> ! {
    exit(b"HardFault\0", false)
}

fn open(name: &[u8], mode: u32) -> u32 {
    let handle = call3(SYS_OPEN, name.as_ptr() as u32, mode, name.len() as u32 - 1);
    if handle == u32::MAX {
        exit(b"a file does not open\0", false);
    }
    handle
}

/// The unused RAM below the stack: `PAINT` until something writes there.
const PAINT: u32 = 0x5AA5_C33C;
const PAINTED: usize = 512;

fn paint() -> &'static mut [u32; PAINTED] {
    // SAFETY: the program has no statics (the linker script says so), so the start of the RAM is
    // the far end of the stack, 14 KB away from anything that runs.
    unsafe { &mut *(0x2000_0000 as *mut [u32; PAINTED]) }
}

/// Runs the pair on a stack whose bottom is the painted RAM's top, and reads how deep it went.
#[inline(never)]
fn stack_used(dst: *mut u8, point: *const u8, scalar: *const u8) -> usize {
    let area = paint();
    area.fill(PAINT);
    let top = area.as_mut_ptr_range().end;
    // SAFETY: r4 (which the call keeps, `checked_x25519` says so) holds the real stack pointer
    // while the function runs on the painted area.
    unsafe {
        asm!(
            "mov r4, sp",
            "mov sp, {top}",
            "bl tower_x25519_cm0",
            "mov sp, r4",
            top = in(reg) top,
            inout("r0") dst => _,
            inout("r1") point => _,
            inout("r2") scalar => _,
            out("r3") _,
            out("r4") _,
            out("r12") _,
            out("lr") _,
        );
    }
    4 * (PAINTED - area.iter().take_while(|w| **w == PAINT).count())
}

/// The next 64 bytes of a file (as words: the field's functions want them aligned).
fn next(input: u32) -> Option<[u32; 16]> {
    let mut pair = [0u32; 16];
    match call3(SYS_READ, input, pair.as_mut_ptr() as u32, 64) {
        0 => Some(pair),
        64 => None, // nothing read: the end
        _ => exit(b"an input file ends in the middle of a pair\0", false),
    }
}

/// Every function of [`FIELD`] on every pair of `field.bin`.
fn field() {
    let input = open(b"field.bin\0", 1); // "rb"
    let output = open(b"field-out.bin\0", 5); // "wb"
    while let Some(pair) = next(input) {
        let mut out = [[0u32; 8]; FIELD.len()];
        for (f, d) in FIELD.iter().zip(&mut out) {
            // SAFETY: three values of eight words.
            unsafe { f(d.as_mut_ptr(), pair.as_ptr(), pair[8..].as_ptr()) };
        }
        if call3(
            SYS_WRITE,
            output,
            (&raw const out) as u32,
            size_of_val(&out) as u32,
        ) != 0
        {
            exit(b"field-out.bin cannot be written\0", false);
        }
    }
}

#[unsafe(no_mangle)]
extern "C" fn reset() -> ! {
    field();
    let input = open(b"in.bin\0", 1); // "rb"
    let output = open(b"out.bin\0", 5); // "wb"
    // A result, a point and a scalar with room to move each to any alignment.
    let (mut dst, mut point, mut scalar) = ([0u8; 36], [0u8; 36], [0u8; 36]);
    let (mut n, mut stack) = (0usize, 0);
    while let Some(pair) = next(input) {
        // SAFETY: 64 bytes, and any byte is a byte.
        let pair: [u8; 64] = unsafe { core::mem::transmute(pair) };
        let (d, p, s) = (n % 4, n / 4 % 4, n / 16 % 4);
        scalar[s..s + 32].copy_from_slice(&pair[..32]);
        point[p..p + 32].copy_from_slice(&pair[32..]);
        dst.fill(0xEE);
        let (dp, pp, sp) = (dst[d..].as_mut_ptr(), point[p..].as_ptr(), scalar[s..].as_ptr());
        if n < 64 {
            stack = stack.max(stack_used(dp, pp, sp));
        }
        // SAFETY: three buffers of 32 bytes.
        if unsafe { checked_x25519(dp, pp, sp) } != 0 {
            exit(b"a register the ABI keeps has changed\0", false);
        }
        if dst[..d].iter().chain(&dst[d + 32..]).any(|b| *b != 0xEE) {
            exit(b"wrote outside of the result\0", false);
        }
        if call3(SYS_WRITE, output, dp as u32, 32) != 0 {
            exit(b"out.bin cannot be written\0", false);
        }
        n += 1;
    }
    let mut line = *b"registers kept, 0000 B of stack\0";
    for (i, digit) in line[16..20].iter_mut().rev().enumerate() {
        *digit = b'0' + (stack / 10usize.pow(i as u32) % 10) as u8;
    }
    exit(&line, true)
}
