//! Framed serial console: the SDK's logging + host-link primitive.
//!
//! The UART is **always framed** (`tower-protocol`): every log record, `print!`,
//! event, and the boot `Hello` is a COBS+CRC+postcard frame on USART1 TX (PA9) at
//! 115200. A raw serial monitor therefore shows binary; use the `tower` host CLI
//! (`tower logs`), which decodes the frames.
//!
//! Architecture (docs/firmware/console.md): the console is **dynamic**: [`manager`] owns USART1
//! (PA9 TX / PA10 RX) and, gated on USB presence (`VBUS_SENSE`/PA12), builds a **DMA-backed
//! `Uart`** while plugged and **drops** it on unplug, which turns the USART's clock off, so an
//! unplugged node sleeps in STOP and idles at µA (`power::clock_needed`). TX runs on DMA1 channel 4, RX on
//! a **circular DMA buffer** on channel 5 (`RingBufferedUartRx`), a different channel group from the WS2812
//! strip's channel 3, so both use DMA at once. While up it splits the UART and runs two halves:
//!
//! * producers (the `log` backend, `print!`, `event`, ...) serialize their message on the spot
//!   and push the postcard payload into [`TX`], a byte ring that stores each message at its real
//!   size ([`PayloadRing`]); the `log` backend and `print!` drop the newest message when it has no
//!   room (a dropped count is reported by the writer), the async producers wait for room;
//!   [`writer_loop`] owns the `UartTx`, pops the oldest payload, assigns the per-frame `seq` (so
//!   a gap means real wire loss, not a queue drop), frames it and DMA-writes;
//! * [`rx_loop`] reads the RX ring and [`route_frame`]s decoded frames into the
//!   console-owned RX channels by type: shell frames to [`SHELL_RX`]; the shell drains its
//!   channel on its own task. The console never calls up into that layer, so the transport
//!   depends only on `tower-protocol`. Because the RX DMA fills the ring in hardware, an incoming
//!   byte is never lost to receiver overrun while a burst or critical section delays the reader;
//! * the **panic** path can't use the (dead) executor, so it quiesces the USART's DMA requests +
//!   interrupts and blocking-writes one frame straight to the USART1 registers via the PAC.
//!
//! **The rev 1.3 board** (feature `core-module-r1`) has no USB-UART bridge: the same framed link
//! runs over a USB CDC-ACM serial port on the STM32's own USB peripheral (PA11/PA12), and
//! [`manager`] is the USB one in `console::usb`, which brings the USB device up only while a host is
//! there (the board has no VBUS sense line; see that module). The queue, the producers, the
//! writer and the RX router are shared: the writer and the router drive the link through two
//! small transport traits (`LinkTx` / `LinkRx`), implemented by the UART halves here and by the
//! CDC endpoints there. The panic path's USART write is a no-op on that board (USART1 is never
//! enabled); the crash breadcrumb reports the crash on the next boot instead.

use core::cell::{Cell, RefCell};
use core::fmt::{self, Write};
use core::future::poll_fn;
#[cfg(target_os = "none")]
use core::panic::PanicInfo;
#[cfg(not(feature = "core-module-r1"))]
use core::ptr::addr_of_mut;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use core::task::Poll;

use critical_section::Mutex;
#[cfg(not(feature = "core-module-r1"))]
use embassy_futures::select::{select, select3};
#[cfg(not(feature = "core-module-r1"))]
use embassy_stm32::dma::InterruptHandler as DmaInterruptHandler;
#[cfg(not(feature = "core-module-r1"))]
use embassy_stm32::exti::ExtiInput;
#[cfg(not(feature = "core-module-r1"))]
use embassy_stm32::mode::Async;
#[cfg(not(feature = "core-module-r1"))]
use embassy_stm32::peripherals::{DMA1_CH4, DMA1_CH5, PA9, PA10, USART1};
#[cfg(not(feature = "core-module-r1"))]
use embassy_stm32::peripherals::{DMA1_CH6, DMA1_CH7};
#[cfg(not(feature = "core-module-r1"))]
use embassy_stm32::usart::{
    Config as UartConfig, InterruptHandler as UsartInterruptHandler, RingBufferedUartRx, Uart, UartTx,
};
#[cfg(not(feature = "core-module-r1"))]
use embassy_stm32::{Peri, bind_interrupts};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_sync::waitqueue::{MultiWakerRegistration, WakerRegistration};
#[cfg(not(feature = "core-module-r1"))]
use embassy_time::with_timeout;
use embassy_time::{Duration, Instant, Timer};
use heapless::{String, Vec};
use log::{LevelFilter, Metadata, Record};
use serde::Serialize;
use tower_protocol::mgmt::MgmtResult;
use tower_protocol::msg::{
    Dropped, Event, GatewayEvent, Hello, Level, Log, MgmtRequest, MgmtResponse, Print, ShellCompletions,
    ShellResponse, ShellResult, Uplink,
};
use tower_protocol::ring::{PayloadRing, RECORD_OVERHEAD};
use tower_protocol::{
    FrameDecoder, MAX_PAYLOAD, MAX_WIRE, Msg, MsgType, decode_frame, decode_msg, encode_frame,
    encode_frame_bytes, encode_payload,
};

use crate::storage::{NS_SYS, Nv};

#[cfg(feature = "core-module-r1")]
mod usb;
#[cfg(feature = "core-module-r1")]
pub use usb::manager;

// Interrupts for the DMA-backed console UART. USART1 covers idle/error events; TX runs on DMA1
// channel 4 and the RX ring on channel 5, both on the shared `DMA1_CHANNEL4_5_6_7` vector, so
// BOTH channel handlers are bound to it. This is a DIFFERENT channel group from the WS2812 strip's
// `DMA1_CH3` (`DMA1_CHANNEL2_3`), so the strip and console coexist on DMA (USART1_RX maps to CH3|CH5).
// The same vector serves channels 6 and 7, the header SPI's (SPI2) RX and TX DMA, and a vector has
// one binding per program, so their handlers are bound here too (`board::HeaderSpiIrqs`).
#[cfg(not(feature = "core-module-r1"))]
bind_interrupts!(pub struct ConsoleIrqs {
    USART1 => UsartInterruptHandler<USART1>;
    DMA1_CHANNEL4_5_6_7 => DmaInterruptHandler<DMA1_CH4>, DmaInterruptHandler<DMA1_CH5>,
        DmaInterruptHandler<DMA1_CH6>, DmaInterruptHandler<DMA1_CH7>;
});

/// The transmit half of the console link, as [`writer_loop`] drives it: the USART of the r2
/// board, or the CDC-ACM IN endpoint of the rev 1.3 board (`console::usb`).
trait LinkTx {
    /// Queue `bytes` on the link. Failures are not reported: a frame lost on the way shows on the
    /// host as a `seq` gap, as on any lossy wire.
    async fn write(&mut self, bytes: &[u8]);
    /// Wait (bounded) until what was written has left.
    async fn drain(&mut self);
}

/// The receive half of the console link, as [`rx_loop`] reads it.
trait LinkRx {
    /// Read what has arrived into `buf`: `Some(n)` bytes, or `None` after a link error (the
    /// caller just reads again).
    async fn read(&mut self, buf: &mut [u8]) -> Option<usize>;
}

#[cfg(not(feature = "core-module-r1"))]
impl LinkTx for UartTx<'static, Async> {
    async fn write(&mut self, bytes: &[u8]) {
        let _ = UartTx::write(self, bytes).await;
    }

    async fn drain(&mut self) {
        flush_bounded(self).await;
    }
}

#[cfg(not(feature = "core-module-r1"))]
impl LinkRx for RingBufferedUartRx<'static> {
    async fn read(&mut self, buf: &mut [u8]) -> Option<usize> {
        RingBufferedUartRx::read(self, buf).await.ok()
    }
}

/// How often [`manager`] looks for a cable whose edge it did not get. Each look costs a wake from
/// STOP, and at two a second they were three quarters of all wakes of a sleeping node.
#[cfg(not(feature = "core-module-r1"))]
const VBUS_POLL: Duration = Duration::from_secs(3);
/// Max log-line / print-text length (clipped past this; fine for a debug console).
const MAX_MSG: usize = 192;
/// Max module-name length carried per log record.
const MOD_LEN: usize = 24;
/// Shell-response text bytes per frame. Kept well under the 247-byte payload budget
/// (`tower_protocol::MAX_PAYLOAD`; a [`ShellResponse`] header is ≤ 10 bytes) so a frame never
/// fails to encode (asserted below). A response of any length goes out as a run of these
/// frames (`chunk`-numbered, `end` set on the last one) that the host reassembles by `cmd_id`;
/// the shell pages it ([`crate::shell`]), so nothing here caps its length.
pub(crate) const SHELL_CHUNK: usize = 192;
// cmd_id (≤3) + chunk (≤3) + end (≤2) + the text's length varint (2) + the text.
const _: () = assert!(3 + 3 + 2 + 2 + SHELL_CHUNK <= MAX_PAYLOAD);
/// Max firmware-name string in `Hello` (the baked-in app/example name).
const FW_LEN: usize = 32;
/// Firmware version string carried in `Hello`: the release line's version with a leading `v`
/// (e.g. `"v0.1.0"`), baked at compile time. Distinct from [`FW_NAME`] (the app name).
const FW_VERSION: &str = concat!("v", env!("CARGO_PKG_VERSION"));
/// `NS_SYS` local key for the persisted boot counter (the `Hello` session_id).
const KEY_BOOT_COUNT: u8 = 0x00;
/// TX ring size (bytes). The queue stores each message as its encoded postcard payload plus a
/// 2-byte record header ([`PayloadRing`]), so it holds as many messages as their bytes allow: a
/// log line with a 40-character message costs ~56 B, so ~27 of them (21 measured on the bench
/// with 56-character messages), or 6 of the largest (247 B) payloads. It replaced a queue of 4
/// owned message structs, each slot sized for the largest message (~280 B), in less RAM than
/// that queue took: every byte here is stack the gateway / push-button products can't spare (the
/// bench-measured gateway high-water is 7360 B of a ~9 KB stack region, see docs/firmware/gateway.md,
/// `system stack status`). A synchronous burst that still outgrows it drops-newest and is
/// reported by the writer's [`Dropped`] marker; the async producers ([`event`], [`uplink`], ...)
/// wait for room instead of dropping while the console is up.
const TX_RING: usize = 1536;
/// Host→device RX-copy capacity for the [`SHELL_RX`]/[`MGMT_RX`] channels. The largest
/// legitimate inner frame is far below `MAX_WIRE`: a `ShellCommand` line caps at the
/// shell's 96 bytes (~110 B framed) and the biggest `MgmtRequest` (a full-MTU
/// `QueuePush`) is ~100 B. A frame larger than this fails the copy wholesale
/// (`heapless` extend rejects, the empty copy is dropped), the same outcome as the
/// shell's own over-long-line rejection, for 112 fewer bytes per queue slot.
const RX_COPY: usize = 160;
/// Event caps: name length, per-field key/value length, and max fields. Sized so the
/// **worst case fits one frame**: postcard ≈ name(1+24) + count(1) + EV_FIELDS·(2 +
/// EV_KEY + EV_VAL) = 25 + 1 + 6·34 = 230 ≤ the 247-byte payload budget (asserted below). The
/// wire type allows up to 8 fields (`Vec<(&str,&str), 8>`); the firmware emits ≤ EV_FIELDS.
const EV_NAME: usize = 24;
const EV_KEY: usize = 12;
const EV_VAL: usize = 20;
const EV_FIELDS: usize = 6;
const _: () = assert!(1 + EV_NAME + 1 + EV_FIELDS * (2 + EV_KEY + EV_VAL) <= MAX_PAYLOAD);
/// Max forwarded-uplink payload: the radio MTU (`tower_protocol::radio::MAX_RADIO_PAYLOAD`;
/// equality is static-asserted in `radio::frame`).
const UPLINK_MAX: usize = tower_protocol::radio::MAX_RADIO_PAYLOAD;
/// The largest record of a management answer: one fits a frame with its [`MgmtResponse`] around it
/// (req_id ≤3, chunk ≤3, end ≤2, the data's length varint 2).
pub const MGMT_RECORD: usize = 128;
const _: () = assert!(3 + 3 + 2 + 2 + MGMT_RECORD <= MAX_PAYLOAD);

/// One message serialized for [`TX`]: its type and postcard payload. Built synchronously, so the
/// message it came from (and everything it borrows) is gone before a producer awaits room, and a
/// producer's future holds one payload-sized buffer, not the message's owned copies. The writer
/// assigns the `seq` and frames it, so dropped messages never consume sequence numbers.
struct Encoded {
    msg_type: MsgType,
    len: usize,
    buf: [u8; MAX_PAYLOAD],
}

impl Encoded {
    fn empty(msg_type: MsgType) -> Self {
        Self {
            msg_type,
            len: 0,
            buf: [0; MAX_PAYLOAD],
        }
    }

    /// Serialize `payload` in place; `false` (counted as a drop) if it encodes past one frame.
    fn encode<T: Serialize>(&mut self, payload: &T) -> bool {
        match encode_payload(payload, &mut self.buf) {
            Ok(n) => {
                self.len = n;
                true
            }
            Err(_) => {
                bump_dropped();
                false
            }
        }
    }

    /// For the async producers, which keep it in their future while they wait for room: `None`
    /// (counted as a drop) if it encodes past one frame.
    fn new<T: Serialize>(msg_type: MsgType, payload: &T) -> Option<Self> {
        let mut e = Self::empty(msg_type);
        e.encode(payload).then_some(e)
    }

    fn bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }
}

/// The producer → writer queue and the wakers of its two sides.
struct TxQueue {
    ring: PayloadRing<TX_RING>,
    /// The writer, parked on an empty ring.
    reader: WakerRegistration,
    /// Async producers parked on a full ring ([`enqueue`]). More than 4 at once wakes them all
    /// (they re-register), which is correct, just busier.
    writers: MultiWakerRegistration<4>,
    /// A drop-marker placeholder is queued (see [`TxQueue::mark_drop`]).
    marker_queued: bool,
}

/// Ring bytes every message leaves free: room for a drop-marker placeholder (an empty
/// `Dropped` record), so the marker can always be queued exactly where messages went missing.
const MARKER_RESERVE: usize = RECORD_OVERHEAD;

impl TxQueue {
    /// Queue a message, leaving [`MARKER_RESERVE`] free, and wake the writer; `false` if it does
    /// not fit.
    fn push(&mut self, e: &Encoded) -> bool {
        if self.ring.room() < RECORD_OVERHEAD + e.len + MARKER_RESERVE {
            return false;
        }
        let pushed = self.ring.push(e.msg_type, e.bytes());
        if pushed {
            self.reader.wake();
        }
        pushed
    }

    /// Queue the drop marker's placeholder behind the messages queued so far, i.e. at the gap a
    /// drop-newest leaves. One at a time: drops counted before the writer reaches it are reported
    /// by it, together. Always fits: every message leaves [`MARKER_RESERVE`] free, and only this
    /// placeholder uses that room.
    fn mark_drop(&mut self) {
        if !self.marker_queued && self.ring.push(MsgType::Dropped, &[]) {
            self.marker_queued = true;
            self.reader.wake();
        }
    }
}

/// Producer → writer queue. Single consumer (the writer task) owns the UART.
static TX: Mutex<RefCell<TxQueue>> = Mutex::new(RefCell::new(TxQueue {
    ring: PayloadRing::new(),
    reader: WakerRegistration::new(),
    writers: MultiWakerRegistration::new(),
    marker_queued: false,
}));
/// Decoded host→device **shell** frames (ShellCommand / ShellComplete), copied whole for the
/// shell to drain on its own task (`crate::shell::serve` spawns it). The console owns this
/// RX buffer and never calls into the shell, so the transport layer doesn't depend on the
/// (higher) shell layer. [`RX_COPY`]-sized; every legitimate shell frame fits.
pub(crate) static SHELL_RX: Channel<CriticalSectionRawMutex, Vec<u8, RX_COPY>, 2> = Channel::new();
/// Decoded host→device **management** frames (MgmtRequest), copied whole for the app to drain
/// via [`mgmt_next`]/[`mgmt_try_next`] on its own loop; same ownership story as [`SHELL_RX`]
/// (the console never calls up into the app). Depth 1 (management is strictly
/// request/response: one outstanding op; a drop just makes the host retry, and the
/// 20 KB part wants every spare `MAX_WIRE` buffer back for stack).
static MGMT_RX: Channel<CriticalSectionRawMutex, Vec<u8, RX_COPY>, 1> = Channel::new();
/// Whether the console is up (a host link is there and [`writer_loop`] is draining: on the r2
/// board USB present and the UART built, on the rev 1.3 board the USB device configured and a
/// host program holding the port open). Set by [`manager`] around the writer's lifetime, through
/// [`set_console_up`]. The "async, never dropped" producers ([`event`], [`ShellFrame::send`],
/// …) apply queue backpressure only while this is true; while it is false they fall back to
/// drop-newest, so a task emitting events on a battery node with USB unplugged is never parked
/// forever on a full queue that has no writer to drain it.
static CONSOLE_UP: AtomicBool = AtomicBool::new(false);
/// Count of messages dropped (a full [`TX`], an encode failure, a frame cut by an unplug);
/// reported by the writer as a [`Dropped`] marker where the drop-marker placeholder sits.
static DROPPED: Mutex<Cell<u32>> = Mutex::new(Cell::new(0));
/// Firmware name for the boot `Hello` (set by [`boot_banner`]); the dynamic console
/// [`manager`] re-emits `Hello` with it on every USB plug-in so the host resyncs.
static FW_NAME: Mutex<RefCell<String<FW_LEN>>> = Mutex::new(RefCell::new(String::new()));
/// Per-boot session id carried in `Hello`: a persisted counter bumped once per boot by
/// [`init_session`], so the host can tell a device reboot from a continuous link.
static SESSION_ID: AtomicU32 = AtomicU32::new(0);
/// Tick timestamp (low 32 bits of `Instant`) of the last decoded host→device frame; the
/// storage maintenance task defers EEPROM slices while the host is actively talking (a CPU
/// stall would eat in-flight RX bytes; see `storage::maintenance`). Wrapping-compared, so the
/// ~36 h wrap at 32 kHz ticks is harmless.
static LAST_HOST_RX: AtomicU32 = AtomicU32::new(0);

/// Whether the console is currently up (a host link is there, see [`CONSOLE_UP`]). Cheap atomic
/// read.
pub fn is_up() -> bool {
    CONSOLE_UP.load(Ordering::Relaxed)
}

/// Raise or drop [`CONSOLE_UP`]. Dropping it also wakes the producers parked on a full ring in
/// [`enqueue`]: with the writer gone they fall back to drop-newest at once, instead of waiting for
/// room that only the next link would free.
fn set_console_up(up: bool) {
    CONSOLE_UP.store(up, Ordering::Relaxed);
    if !up {
        critical_section::with(|cs| TX.borrow_ref_mut(cs).writers.wake());
    }
}

/// Empty the queue while there is no writer, counting what it held as dropped, and wake the
/// producers waiting for room. Frees room so a producer that raced the link going down (checked
/// [`CONSOLE_UP`] just before it cleared) can't stay parked on a full ring.
fn drain_queue() {
    let (drained, had_marker) = critical_section::with(|cs| {
        let mut q = TX.borrow_ref_mut(cs);
        let had_marker = q.marker_queued;
        let n = q.ring.clear() - u32::from(had_marker);
        q.marker_queued = false;
        q.writers.wake();
        (n, had_marker)
    });
    if drained > 0 || had_marker {
        add_dropped(drained); // and the marker's placeholder again, for the next link
    }
}

/// Ticks since the last decoded host→device frame (u32::MAX before the first one).
pub fn host_rx_age_ticks() -> u32 {
    let last = LAST_HOST_RX.load(Ordering::Relaxed);
    if last == 0 {
        return u32::MAX;
    }
    (Instant::now().as_ticks() as u32).wrapping_sub(last)
}

fn bump_dropped() {
    add_dropped(1);
}

/// Count `n` drops and queue the marker's placeholder. Never call it while [`TX`] is borrowed.
fn add_dropped(n: u32) {
    critical_section::with(|cs| {
        let c = DROPPED.borrow(cs);
        c.set(c.get().saturating_add(n));
        TX.borrow_ref_mut(cs).mark_drop();
    });
}

fn take_dropped() -> u32 {
    critical_section::with(|cs| {
        let c = DROPPED.borrow(cs);
        let n = c.get();
        c.set(0);
        n
    })
}

/// Push `e` into [`TX`] and wake the writer; `false` if the ring has no room for it.
fn push(e: &Encoded) -> bool {
    critical_section::with(|cs| TX.borrow_ref_mut(cs).push(e))
}

/// Queue a message, dropping it (drop-newest) and bumping [`DROPPED`] if the ring has no room.
/// Non-blocking: safe from any context (IRQ, the `log` backend). Encodes in place: the `log`
/// backend calls this with the formatted line still on its stack, and a message moved through
/// an `Option` cost that frame a second payload-sized copy.
fn try_enqueue<T: Serialize>(msg_type: MsgType, payload: &T) {
    let mut e = Encoded::empty(msg_type);
    if e.encode(payload) && !push(&e) {
        bump_dropped();
    }
}

/// Queue a message for the "async, never dropped" producers ([`event`],
/// [`ShellFrame::send`], [`shell_completions`], ...).
///
/// While the console is up ([`CONSOLE_UP`]) this applies real backpressure, awaiting room in the
/// ring so a burst is never dropped. While it is **down** it falls back to non-blocking
/// drop-newest: with no [`writer_loop`] draining [`TX`], waiting on a full ring would park the
/// calling task until the next USB plug-in, silently stalling e.g. a battery node's measure loop.
/// If the link goes down *during* a backpressured wait, [`set_console_up`] wakes the waiters and
/// they drop instead of waiting on (and [`manager`]'s unplugged poll still empties the ring,
/// counting drops), so the stall is bounded, never indefinite.
///
/// By reference: the caller's future already holds the message, and one moved in here would be a
/// second payload-sized copy in it (a future keeps an argument and the local it moves into).
async fn enqueue(e: Option<&Encoded>) {
    let Some(e) = e else {
        return;
    };
    if !CONSOLE_UP.load(Ordering::Relaxed) {
        if !push(e) {
            bump_dropped();
        }
        return;
    }
    let dropped = poll_fn(|cx| {
        critical_section::with(|cs| {
            let mut q = TX.borrow_ref_mut(cs);
            if q.push(e) {
                Poll::Ready(false)
            } else if !CONSOLE_UP.load(Ordering::Relaxed) {
                Poll::Ready(true) // the writer went away while we waited: drop-newest
            } else {
                q.writers.register(cx.waker());
                Poll::Pending
            }
        })
    })
    .await;
    if dropped {
        bump_dropped(); // outside the borrow of `TX` (it re-borrows to queue the marker)
    }
}

/// `s` clipped to at most `n` bytes, at a char boundary.
pub(crate) fn clip_str(s: &str, n: usize) -> &str {
    let mut end = s.len().min(n);
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    // `get`, not a checked slice: `end` is a char boundary already, and a checked slice would
    // link core's slicing panic, whose message pulls in ~4.5 KB of Unicode tables.
    s.get(..end).unwrap_or("")
}

/// Copy a string into a bounded buffer, clipping at a char boundary (ASCII in practice).
fn clip<const N: usize>(s: &str) -> String<N> {
    let mut out = String::new();
    let _ = out.push_str(clip_str(s, N));
    out
}

/// A `fmt::Write` sink over a bounded [`String`] that **truncates** rather than
/// failing. A plain `write!` into a `heapless::String` rejects any single piece that
/// would overflow *wholesale*, so `log::info!("{}", over_long)` would log an **empty**
/// line. This sink instead writes what fits (at a char boundary) and silently drops
/// the rest, so over-long messages clip gracefully.
struct Clipper<const N: usize>(String<N>);

impl<const N: usize> Write for Clipper<N> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let room = N - self.0.len();
        if room == 0 {
            return Ok(());
        }
        let mut end = s.len().min(room);
        while end > 0 && !s.is_char_boundary(end) {
            end -= 1;
        }
        let _ = self.0.push_str(s.get(..end).unwrap_or(""));
        Ok(())
    }
}

fn map_level(l: log::Level) -> Level {
    match l {
        log::Level::Error => Level::Error,
        log::Level::Warn => Level::Warn,
        log::Level::Info => Level::Info,
        log::Level::Debug => Level::Debug,
        log::Level::Trace => Level::Trace,
    }
}

/// `log` backend: renders the record and queues it as a [`Log`]; the host does the timestamp /
/// colour / columns.
struct ConsoleLogger;

impl log::Log for ConsoleLogger {
    fn enabled(&self, _: &Metadata) -> bool {
        true // level filtering is handled by `log`'s max-level check
    }

    fn log(&self, record: &Record) {
        let mut message = Clipper::<MAX_MSG>(String::new());
        let _ = write!(message, "{}", record.args()); // truncates past MAX_MSG (never empties)
        // The last `::` segment (`rfind` on a char: a `str` pattern's reverse search would link
        // core's slicing panic and its Unicode tables).
        let target = record.target();
        let module = target
            .rfind(':')
            .and_then(|i| target.get(i + 1..))
            .unwrap_or(target);
        try_enqueue(
            MsgType::Log,
            &Log {
                level: map_level(record.level()),
                uptime_us: Instant::now().as_micros(),
                module: clip_str(module, MOD_LEN),
                message: message.0.as_str(),
            },
        );
    }

    fn flush(&self) {}
}

static LOGGER: ConsoleLogger = ConsoleLogger;

/// Install the `log` backend at `max_level`. Call once at start-up; the console UART
/// itself is brought up/down dynamically by [`manager`] as USB is plugged/unplugged,
/// but the backend (which only enqueues into [`TX`]) is always present; when no UART
/// exists the queue simply drops (harmless).
pub fn install_logger(max_level: LevelFilter) {
    // SAFETY: the `_racy` variants (the M0+ has no atomic CAS) want no other call at the same time; this
    // is called once, before any task or log call runs.
    unsafe {
        let _ = log::set_logger_racy(&LOGGER);
        log::set_max_level_racy(max_level);
    }
}

// DMA ring buffer for the console RX, rebuilt on each USB plug-in. The RX DMA fills this circular
// buffer in hardware, so a byte is never lost to receiver overrun while an ISR / critical section /
// TX flood delays the reader (the old interrupt-per-byte path's ~1% loss). A fresh `&'static mut`
// per build is sound because [`manager`] keeps at most one console alive at a time. TX DMAs from
// the per-frame buffer of each [`Frame`], so no persistent TX buffer is needed.
#[cfg(not(feature = "core-module-r1"))]
static mut RX_DMA_BUF: [u8; 256] = [0; 256];

/// USB-presence-gated **dynamic** console. Owns USART1 + PA9/PA10 for the whole run.
/// While USB is present (`VBUS_SENSE`/PA12 high) it builds the DMA-backed `Uart` and runs
/// the framed writer + the RX frame-router; on unplug it **drops** the UART (which
/// disables USART1 and its clock, so the executor can enter STOP and idle at µA), then parks
/// on the PA12 EXTI edge (which wakes the MCU out of STOP to bring the console back on
/// plug-in). Spawned by [`board::Board::take`](crate::board::Board::take).
///
/// `usart1`/`tx_pin`/`rx_pin` are held to reserve the peripherals; each build
/// re-acquires them with `steal()` (sound: exactly one instance is alive at a time).
#[cfg(not(feature = "core-module-r1"))]
#[embassy_executor::task]
pub async fn manager(
    usart1: Peri<'static, USART1>,
    tx_pin: Peri<'static, PA9>,
    rx_pin: Peri<'static, PA10>,
    tx_dma: Peri<'static, DMA1_CH4>,
    rx_dma: Peri<'static, DMA1_CH5>,
    mut vbus: ExtiInput<'static, Async>,
) {
    let _reserved = (usart1, tx_pin, rx_pin, tx_dma, rx_dma);
    loop {
        // Wait for USB present. The PA12 EXTI edge wakes the executor out of STOP the
        // instant VBUS rises. The look now and then is for an edge that got lost all the same (it
        // came between two waits), so that no cable is ever overlooked.
        while !vbus.is_high() {
            let _ = select(vbus.wait_for_high(), Timer::after(VBUS_POLL)).await;
            #[cfg(feature = "bench-unplug")]
            crate::rt::power::replug_when_due();
            if vbus.is_high() {
                // The wake VBUS rising caused: what is queued is the backlog (the boot lines, a
                // crash report) the writer is about to send, not something to drop.
                break;
            }
            // Drain anything left in the queue while there's no writer (counting it as dropped):
            // frees room so a producer that raced the unplug (checked CONSOLE_UP just before it
            // cleared) can't stay parked on a full ring; it wakes within one poll cycle.
            drain_queue();
        }
        Timer::after(Duration::from_millis(50)).await; // debounce
        if !vbus.is_high() {
            continue;
        }

        // Build the DMA-backed console UART. SAFETY: at most one console is alive at a time.
        // Arg order is embassy's: (peri, rx-pin, tx-pin, tx-dma, rx-dma, irqs, config).
        let uart = unsafe {
            Uart::new(
                USART1::steal(),
                PA10::steal(),     // RX pin
                PA9::steal(),      // TX pin
                DMA1_CH4::steal(), // TX DMA (DMA1_CHANNEL4_5_6_7 group, not the strip's CH3)
                DMA1_CH5::steal(), // RX DMA
                ConsoleIrqs,
                UartConfig::default(),
            )
        };
        let Ok(uart) = uart else {
            Timer::after(Duration::from_millis(500)).await; // avoid a tight rebuild loop
            continue;
        };
        let (mut tx, rx) = uart.split();
        // Equip RX with the circular DMA buffer: hardware fills it, so a slow reader can't overrun.
        // SAFETY: only this task names the buffer, and the receiver that held it last went with the
        // session before.
        let mut rx = rx.into_ring_buffered(unsafe { &mut *addr_of_mut!(RX_DMA_BUF) });

        // Console is up: the writer below drains TX, so producers may now apply
        // backpressure (see `enqueue`). Set this before the Hello so it takes the same path.
        set_console_up(true);

        // The writer synthesizes the session `Hello` as its own first frame (see `writer_loop`),
        // so the host resyncs its per-link `seq` on every plug-in WITHOUT the Hello ever riding
        // the shared producer queue, where a burst of logs racing the plug-in could drop it
        // (drop-newest) and strand the host on a stale seq (docs/firmware/console.md).

        // Run the writer + RX router until USB is unplugged (debounced), then tear the
        // UART down by dropping `tx`/`rx` at the end of this scope.
        let unplug = async {
            vbus.wait_for_low().await;
            Timer::after(Duration::from_millis(50)).await;
        };
        let _ = select3(writer_loop(&mut tx), rx_loop(&mut rx), unplug).await;
        // Console is down: no writer will drain the queue until the next plug-in, so producers
        // must fall back to drop-newest (see `enqueue`). Clear this before dropping the UART.
        set_console_up(false);
        // tx/rx drop → USART1 disabled → STOP re-enabled while unplugged.
    }
}

/// TX-drain wait for the writer, **bounded**. embassy's `UartTx::flush` awaits the USART TC flag
/// via a one-shot TCIE arm, and the RX ring's status sweep (`check_idle_and_errors`, polled by
/// [`rx_loop`] on every wake) clears the WHOLE ISR snapshot to ICR, **TC included**. If TC rises
/// in the µs gap between the writer's flush poll and the RX sweep in the same executor cycle, the
/// sweep consumes the flag before flush observes it (in the other interleaving the USART ISR sees
/// TC already cleared and returns without waking): flush then waits for a TC edge that can never
/// come (the writer IS the only TX producer), parking it forever. Downstream, `TX` fills
/// and every backpressured producer (a gateway's whole main loop) parks with it: silent, deaf,
/// IWDG still fed. Bench casualty 2026-07-13 (dongle wedged after hours; NRST recovered it).
/// A full ~270 B frame drains in ~24 ms at 115200, so the 50 ms ceiling never truncates a real
/// drain; on a consumed TC the writer merely goes on a frame-time early.
#[cfg(not(feature = "core-module-r1"))]
async fn flush_bounded(tx: &mut UartTx<'static, Async>) {
    let _ = with_timeout(Duration::from_millis(50), tx.flush()).await;
}

/// Scope guard that counts `.0` dropped frames if destroyed while still armed. [`writer_loop`]
/// arms it after dequeuing an item so that if the writer is cancelled (USB unplug via `select3`)
/// before the item reaches the link, the loss is still reflected in the host's Dropped
/// accounting: one message, or the whole count a marker was about to report. It is disarmed
/// (`.0 = 0`) once the item's bytes are in the link (the UART ring, the USB endpoint).
struct OnCancelDrop(u32);

impl Drop for OnCancelDrop {
    fn drop(&mut self) {
        if self.0 > 0 {
            add_dropped(self.0);
        }
    }
}

/// Drain [`TX`] over `tx` until cancelled. The link's clock (USART1, or the USB of the rev 1.3 board)
/// is on for as long as this runs, which holds STOP off, so the await of a transfer sleeps in WFI
/// with the clocks live (`power::clock_needed`).
async fn writer_loop(tx: &mut impl LinkTx) {
    let mut seq: u16 = 0;

    // The writer emits the session's opening frames ITSELF, not via the shared producer queue,
    // so a burst of logs racing a plug-in can never bump the `Hello` out of a full TX ring
    // (drop-newest). The host relies on decoding a fresh Hello to reset its per-link `seq`
    // tracking (docs/firmware/console.md); dropping it would strand the host on a stale seq and print a
    // spurious wire-loss warning. Lead with a lone 0x00 to flush any partial frame left on the
    // host's decoder, then the Hello as seq 0.
    //
    // (Historical: a chatty boot backlog draining right after this Hello used to lose host→device
    // bytes to receiver overrun: the old interrupt-per-byte RX couldn't be serviced within one
    // ~87 µs char-time while the TX flood monopolized the core. RX now runs on a circular DMA
    // buffer (channel 5), filled in hardware independent of CPU/ISR latency, so a byte is no
    // longer dropped during the flood. The host CLI's post-Hello settle stays as belt-and-braces.)
    {
        tx.write(&[0u8]).await;
        tx.drain().await;
        // Framed before the write (as every frame below), so the name and the message are not
        // held across it.
        let hello = {
            let name = firmware_name();
            Frame::new(
                &mut seq,
                MsgType::Hello,
                // The schema tag in this (and every) frame header is the lockstep check: a host
                // built from another checkout refuses the frame before reading it, and names this
                // firmware from these fields in its mismatch message.
                &Hello {
                    firmware_name: &name,
                    firmware_version: FW_VERSION,
                    session_id: session_id(),
                },
            )
        };
        if let Some(frame) = &hello {
            tx.write(frame.bytes()).await;
        }
    }

    loop {
        // The record is framed as soon as it is popped, inside this block, so the write below
        // holds only the frame and not the record as well: this future is part of the console
        // manager's static task, where a second buffer would cost ~250 B of the 20 KB of RAM.
        let (frame, mut cancel_guard) = {
            let mut payload = [0u8; MAX_PAYLOAD];
            let (msg_type, len) = poll_fn(|cx| {
                critical_section::with(|cs| {
                    let mut q = TX.borrow_ref_mut(cs);
                    match q.ring.pop(&mut payload) {
                        Some(popped) => {
                            if popped.0 == MsgType::Dropped {
                                q.marker_queued = false;
                            }
                            q.writers.wake(); // room freed for a producer waiting on a full ring
                            Poll::Ready(popped)
                        }
                        None => {
                            q.reader.register(cx.waker());
                            Poll::Pending
                        }
                    }
                })
            })
            .await;
            // Count this dequeued item as dropped if the writer is cancelled (USB unplug via the
            // manager's `select3`) before it is handed to the link; this keeps the host's Dropped
            // accounting exact even for the "never dropped" backpressured producers. Disarmed once
            // the item's bytes are written into the link (the UART ring, the USB endpoint).
            let mut cancel_guard = OnCancelDrop(1);
            let frame = if msg_type == MsgType::Dropped {
                // The placeholder queued where messages went missing: report every drop counted so
                // far right here, so the host shows the marker at the gap, not before the backlog.
                let dropped = take_dropped();
                cancel_guard.0 = dropped;
                if dropped > 0 {
                    Frame::new(&mut seq, MsgType::Dropped, &Dropped { count: dropped })
                } else {
                    None
                }
            } else {
                Frame::from_payload(&mut seq, msg_type, &payload[..len])
            };
            (frame, cancel_guard)
        };
        // Moved into the `if let`, so the frame is held across this write only: a buffer held
        // across two awaits (the drain below as well) is laid out apart from every other state of
        // the future, the Hello's frame included.
        if let Some(frame) = frame {
            tx.write(frame.bytes()).await;
        }
        cancel_guard.0 = 0; // item's bytes are in the link, not a drop
        // Drain the ring (still under the guard) before idling, so the frames actually
        // leave the wire rather than sitting in the buffer when STOP is next allowed.
        // Bounded: an unbounded flush can lose its TC flag to the RX ring's status
        // sweep and park the writer (and the whole console) forever (see
        // `flush_bounded`).
        tx.drain().await;
    }
}

/// Read `rx` and route decoded frames (until cancelled): shell frames go to [`SHELL_RX`], a
/// console-owned channel the shell drains on its own task. Owning RX here (instead of the
/// shell owning it) is what lets the console be torn down and rebuilt across USB plug/unplug.
async fn rx_loop(rx: &mut impl LinkRx) {
    let mut dec = FrameDecoder::new();
    // 64 bytes: also exactly one CDC-ACM packet on the rev 1.3 board (a packet read needs room for
    // a whole max-size packet).
    let mut buf = [0u8; 64];
    loop {
        let Some(n) = rx.read(&mut buf).await else {
            continue;
        };
        for &b in &buf[..n] {
            if let Some(inner) = dec.push(b) {
                route_frame(inner).await;
            }
        }
    }
}

/// Route one decoded inner frame by message type. The console (the lowest, transport layer)
/// does **not** call up into the shell: it copies each frame into the console-owned RX
/// channel for that traffic ([`SHELL_RX`]) and the higher layer drains it on its own task.
/// So this module depends only on `tower-protocol`, and adding a new host→device consumer
/// means adding a channel here, not a hard call into another subsystem.
async fn route_frame(inner: &[u8]) {
    let Ok((mt, _seq, _payload)) = decode_frame(inner) else {
        return;
    };
    // Non-zero by construction at boot+1 tick; 0 is reserved as "never" in host_rx_age_ticks.
    let now = Instant::now().as_ticks() as u32;
    LAST_HOST_RX.store(if now == 0 { 1 } else { now }, Ordering::Relaxed);
    match mt {
        MsgType::ShellCommand | MsgType::ShellComplete => {
            // Copy the whole frame for the shell to re-decode on its drain task. Depth-2 queue;
            // a request/response shell sends one command at a time, so it rarely holds >1, and a
            // drop (queue full) just makes the host retry; it never stalls the RX loop. An
            // over-RX_COPY frame fails the copy wholesale (empty Vec, dropped below); no
            // legitimate frame is that big (see RX_COPY).
            let mut v: Vec<u8, RX_COPY> = Vec::new();
            if v.extend_from_slice(inner).is_ok() {
                let _ = SHELL_RX.try_send(v);
            }
        }
        MsgType::MgmtRequest => {
            let mut v: Vec<u8, RX_COPY> = Vec::new();
            if v.extend_from_slice(inner).is_ok() {
                let _ = MGMT_RX.try_send(v);
            }
        }
        _ => {}
    }
}

/// A management request on its way to the app that serves it: a whole frame, [decoded](Self::request)
/// where it is looked at.
pub struct MgmtFrame(Vec<u8, RX_COPY>);

impl MgmtFrame {
    /// `None`: not one this firmware reads.
    pub fn request(&self) -> Option<MgmtRequest<'_>> {
        match decode_msg(&self.0) {
            Ok((_, Msg::MgmtRequest(request))) => Some(request),
            _ => None,
        }
    }
}

/// Await the next management request. Apps that serve the management channel (the gateway; nodes
/// while on USB, for cable pairing) drain this on their own loop.
pub async fn mgmt_next() -> MgmtFrame {
    MgmtFrame(MGMT_RX.receive().await)
}

/// Whether a host→device management frame is waiting, without taking it: a long radio
/// operation (an FHSS schedule scan) can end early to let its loop serve the cable host.
pub fn mgmt_pending() -> bool {
    !MGMT_RX.is_empty()
}

/// Non-blocking [`mgmt_next`], for a main loop that polls between radio slices.
pub fn mgmt_try_next() -> Option<MgmtFrame> {
    MGMT_RX.try_receive().ok().map(MgmtFrame)
}

/// One wire frame (COBS + CRC + header around a postcard payload), ready for the link. The
/// writer frames a message before it awaits the write, so it never holds the message and its
/// frame at once (see [`writer_loop`]).
struct Frame {
    buf: [u8; MAX_WIRE],
    len: usize,
}

impl Frame {
    /// Frame `payload` as `msg_type` with the next `seq`. An encode failure (payload over budget)
    /// is counted as a drop rather than silently lost, and yields `None`. The writer's own frames
    /// (`Hello`, `Dropped`); queued messages are already encoded ([`Frame::from_payload`]).
    fn new<T: Serialize>(seq: &mut u16, msg_type: MsgType, payload: &T) -> Option<Self> {
        let mut buf = [0u8; MAX_WIRE];
        Self::done(seq, encode_frame(msg_type, *seq, payload, &mut buf).ok(), buf)
    }

    /// [`Frame::new`] for a payload that is already postcard-encoded (a message popped from [`TX`]).
    fn from_payload(seq: &mut u16, msg_type: MsgType, payload: &[u8]) -> Option<Self> {
        let mut buf = [0u8; MAX_WIRE];
        Self::done(
            seq,
            encode_frame_bytes(msg_type, *seq, payload, &mut buf).ok(),
            buf,
        )
    }

    /// Take the next `seq` for an encoded frame of `len` bytes, or count the failed one as a drop.
    fn done(seq: &mut u16, len: Option<usize>, buf: [u8; MAX_WIRE]) -> Option<Self> {
        match len {
            Some(len) => {
                *seq = seq.wrapping_add(1);
                Some(Self { buf, len })
            }
            None => {
                bump_dropped();
                None
            }
        }
    }

    fn bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }
}

/// Emit a self-describing event (key=value pairs) to the host, rendered by
/// `tower events` without any per-app schema. **Async**: while USB is present it applies
/// backpressure (never dropped); while unplugged (no host, no writer) it drops (counted in
/// the [`Dropped`] marker) rather than parking the caller, so a battery node's measure loop
/// keeps running. Extra fields beyond [`EV_FIELDS`] and over-long strings are clipped.
///
/// ```ignore
/// console::event("measurement", &[("temp", "23.5"), ("rh", "41")]).await;
/// ```
pub async fn event(name: &str, fields: &[(&str, &str)]) {
    let e = {
        let mut wire: Vec<(&str, &str), 8> = Vec::new();
        for &(k, v) in fields.iter().take(EV_FIELDS) {
            let _ = wire.push((clip_str(k, EV_KEY), clip_str(v, EV_VAL)));
        }
        Encoded::new(
            MsgType::Event,
            &Event {
                name: clip_str(name, EV_NAME),
                fields: wire,
            },
        )
    };
    enqueue(e.as_ref()).await;
}

/// [`event`] without the wait: queued now, or dropped (and counted, like a log line) when the
/// console queue is full. For a task whose RAM matters: the async form keeps an encoded payload
/// in the caller's future for as long as it waits.
pub fn event_now(name: &str, fields: &[(&str, &str)]) {
    let mut wire: Vec<(&str, &str), 8> = Vec::new();
    for &(k, v) in fields.iter().take(EV_FIELDS) {
        let _ = wire.push((clip_str(k, EV_KEY), clip_str(v, EV_VAL)));
    }
    try_enqueue(
        MsgType::Event,
        &Event {
            name: clip_str(name, EV_NAME),
            fields: wire,
        },
    );
}

/// One frame of a shell command response, encoded: `text` (at most [`SHELL_CHUNK`] bytes, clipped
/// past that) as frame number `chunk`; `end`, the command's result, on the last one. Used by the shell
/// engine ([`crate::shell`]), which pages a response of any length.
pub(crate) struct ShellFrame(Option<Encoded>);

impl ShellFrame {
    pub(crate) fn new(cmd_id: u16, chunk: u16, end: Option<ShellResult>, text: &str) -> Self {
        Self(Encoded::new(
            MsgType::ShellResponse,
            &ShellResponse {
                cmd_id,
                chunk,
                end,
                text: clip_str(text, SHELL_CHUNK),
            },
        ))
    }

    /// Queue it if there is room now; `false`: there is not, [`send`](Self::send) it.
    pub(crate) fn try_send(&self) -> bool {
        self.0.as_ref().is_none_or(push)
    }

    /// Queue it. Async: backpressured while USB is present (a shell command only arrives over a
    /// live console, so the writer is up to drain it).
    pub(crate) async fn send(&self) {
        enqueue(self.0.as_ref()).await;
    }
}

/// Send a completion result. Async: never dropped. Used by the shell engine. Encoded before the
/// future exists, so the future holds the encoded payload alone, not the completions as well.
pub fn shell_completions(c: ShellCompletions<'static>) -> impl Future<Output = ()> {
    let e = Encoded::new(MsgType::ShellCompletions, &c);
    async move { enqueue(e.as_ref()).await }
}

/// Forward one decrypted, authenticated radio uplink to the host, verbatim: the
/// gateway app's bridge primitive. `data` past the radio MTU is clipped (cannot
/// happen for a frame that came out of the net layer). Async: backpressured while
/// USB is present (a gateway is USB-powered by definition, so this is the normal
/// path); drop-newest while down, counted in the [`Dropped`] marker.
pub async fn uplink(node_addr: u32, counter: u32, rssi: i8, lqi: u8, data: &[u8]) {
    let e = Encoded::new(
        MsgType::Uplink,
        &Uplink {
            node_addr,
            counter,
            rssi,
            lqi,
            data: &data[..data.len().min(UPLINK_MAX)],
        },
    );
    enqueue(e.as_ref()).await;
}

/// The answer to management request `req_id`: any number of [`record`](Self::record)s, then
/// [`end`](Self::end). Async: backpressured while USB is present.
pub struct MgmtReply {
    req_id: u16,
    chunk: u16,
}

impl MgmtReply {
    pub fn new(req_id: u16) -> Self {
        Self { req_id, chunk: 0 }
    }

    /// Send one record of the answer, a frame of its own; more follow, or [`end`](Self::end).
    pub async fn record<T: Serialize>(&mut self, record: &T) {
        let e = encode_record(self.req_id, self.chunk, None, record);
        self.chunk = self.chunk.wrapping_add(1);
        enqueue(e.as_ref()).await;
    }

    /// The end of the answer, with how the request went.
    pub async fn end(self, result: MgmtResult) {
        let e = Encoded::new(
            MsgType::MgmtResponse,
            &MgmtResponse {
                req_id: self.req_id,
                chunk: self.chunk,
                end: Some(result),
                data: &[],
            },
        );
        enqueue(e.as_ref()).await;
    }
}

/// Answer management request `req_id` with its result alone.
pub async fn mgmt_result(req_id: u16, result: MgmtResult) {
    MgmtReply::new(req_id).end(result).await;
}

/// Answer management request `req_id`: it went well, and here is its one record.
pub async fn mgmt_record<T: Serialize>(req_id: u16, record: &T) {
    let e = encode_record(req_id, 0, Some(MgmtResult::Ok), record);
    enqueue(e.as_ref()).await;
}

/// One frame of a management answer with a record in it. `None` (counted as a drop) for a record past
/// [`MGMT_RECORD`]: the host times out, and the counter says why.
fn encode_record<T: Serialize>(
    req_id: u16,
    chunk: u16,
    end: Option<MgmtResult>,
    record: &T,
) -> Option<Encoded> {
    let mut buf = [0u8; MGMT_RECORD];
    let Ok(n) = encode_payload(record, &mut buf) else {
        bump_dropped();
        return None;
    };
    Encoded::new(
        MsgType::MgmtResponse,
        &MgmtResponse {
            req_id,
            chunk,
            end,
            data: &buf[..n],
        },
    )
}

/// Tell the host something that is neither a node's message nor an answer. Async: backpressured while
/// USB is present.
pub async fn gateway_event(event: GatewayEvent) {
    let e = Encoded::new(MsgType::GatewayEvent, &event);
    enqueue(e.as_ref()).await;
}

/// Record the firmware name and emit the boot banner log. Called by the [`app!`](crate::app)
/// macro at start-up. The name is stored so the console [`writer_loop`] emits the session `Hello`
/// as its own first frame on every plug-in (it does not ride the producer queue).
pub fn boot_banner(name: &str) {
    critical_section::with(|cs| {
        *FW_NAME.borrow(cs).borrow_mut() = clip(name);
    });
    log::info!(target: "boot", "booted: {}", name);
}

/// The firmware name recorded by [`boot_banner`]: the app/example name carried in `Hello` and
/// shown by `tower`'s connect banner. The shell's `resource` command reports this so its
/// "firmware:" line matches the boot `Hello`.
pub fn firmware_name() -> String<FW_LEN> {
    critical_section::with(|cs| FW_NAME.borrow(cs).borrow().clone())
}

/// The baked-in firmware version string carried in `Hello` (the release line's, `v`-prefixed).
pub fn firmware_version() -> &'static str {
    FW_VERSION
}

/// The per-boot session id carried in `Hello` (0 until [`init_session`] runs).
pub fn session_id() -> u32 {
    SESSION_ID.load(Ordering::Relaxed)
}

/// Read, increment, and persist the per-boot session counter once at start-up (the `Hello`
/// `session_id`). Called by the [`app!`](crate::app) macro after the KV store is installed and
/// before the console emits its first `Hello`. Best-effort: if the store can't be read the
/// counter restarts at 1, and a failed persist just means two boots may share an id; the id is
/// a reboot *hint* for the host, not a security guarantee (that is the radio TX-counter's job).
///
/// **Boot-loop backoff:** the [`bootguard`](crate::rt::bootguard) tracks consecutive fast resets in
/// reset-surviving RAM. Once a unit is judged to be looping, this stops writing the counter to
/// EEPROM (reporting a RAM-derived id instead) so a wedged/brown-out-looping node can't grind the
/// store one record per reset (see `docs/firmware/storage.md`).
///
/// This append used to be the classic trigger of the multi-second compaction stall (the "~5 s
/// hung boot" every Nth reboot). With the default [`storage::maintenance`](crate::storage::maintenance)
/// task the store is compacted incrementally *before* it fills, so in steady state this write is
/// just one ~12-byte append (a few word-programs); the synchronous flip remains only as the
/// never-ran-maintenance fallback (docs/firmware/storage.md).
pub fn init_session(kv: Nv, spawner: crate::Spawner) {
    let resets = crate::rt::bootguard::on_boot(spawner);
    let sys = kv.scope(NS_SYS);
    let stored = sys.get::<u32>(KEY_BOOT_COUNT).ok().flatten().unwrap_or(0);
    if crate::rt::bootguard::is_looping() {
        // Looping: do NOT touch EEPROM. Report a RAM-derived id so the host still sees it move
        // per reset, without persisting a record each time.
        SESSION_ID.store(stored.wrapping_add(resets), Ordering::Relaxed);
    } else {
        let next = stored.wrapping_add(1);
        let _ = sys.set::<u32>(KEY_BOOT_COUNT, &next);
        SESSION_ID.store(next, Ordering::Relaxed);
    }
}

/// Await the writer draining every queued frame, then a short tail for the last frame to clear
/// the UART. A caller that resets the MCU right after emitting a final response (the shell's
/// `system reboot`) uses this so the reset can't cut the response off mid-frame; the old fixed
/// 150 ms sleep was shorter than a full queue at 115200 baud (~190 ms then; a full [`TX`] ring
/// takes ~150 ms). Bounded so an absent/wedged writer (console down) can't hang the caller.
pub async fn flush() {
    for _ in 0..200 {
        if critical_section::with(|cs| TX.borrow_ref(cs).ring.is_empty()) {
            break;
        }
        Timer::after(Duration::from_millis(5)).await;
    }
    // The last dequeued frame may still be in the UART ring/shift register; a full ~270-byte
    // frame is ~24 ms at 115200 8N1.
    Timer::after(Duration::from_millis(30)).await;
}

/// Backing function for [`print!`](crate::print)/[`println!`](crate::println).
pub fn _print(args: fmt::Arguments) {
    let mut s = Clipper::<MAX_MSG>(String::new());
    let _ = write!(s, "{}", args);
    try_enqueue(MsgType::Print, &Print { text: s.0.as_str() });
}

/// Write formatted text to the console with no trailing newline.
#[macro_export]
macro_rules! print {
    ($($arg:tt)*) => { $crate::console::_print(format_args!($($arg)*)) };
}

/// Write formatted text to the console as a line of its own (`\n` at its end).
#[macro_export]
macro_rules! println {
    () => { $crate::console::_print(format_args!("\n")) };
    ($($arg:tt)*) => {
        $crate::console::_print(format_args!("{}\n", format_args!($($arg)*)))
    };
}

/// Blocking-write one framed `Error` [`Log`] straight to the USART1 registers via the PAC,
/// bypassing the (dead) executor and the channel. Shared by the [`on_panic`] handler and the
/// `HardFault` exception; both run with the executor stopped and interrupts effectively ours.
/// If the console UART isn't up (USART1 disabled, USB not attached), it's a no-op: there is
/// nowhere to send. `uptime_us` is the real timebase (the time driver is a peripheral, still
/// live here) so the crash time is preserved, not reported as 0.
#[cfg(target_os = "none")]
fn blocking_emit_error(module: &str, message: &str) {
    use embassy_stm32::pac::USART1;

    if !USART1.cr1().read().ue() {
        return;
    }
    // Take sole ownership of TDR: clear the USART DMA requests so a stale TX DMA (ch 4) can't push
    // bytes into TDR concurrently with our direct writes, and silence the RX/TX interrupt enables.
    USART1.cr3().modify(|w| {
        w.set_dmat(false);
        w.set_dmar(false);
    });
    USART1.cr1().modify(|w| {
        w.set_txeie(false);
        w.set_rxneie(false);
    });
    let payload = Log {
        level: Level::Error,
        uptime_us: Instant::now().as_micros(),
        module,
        message,
    };
    let mut buf = [0u8; MAX_WIRE];
    if let Ok(n) = encode_frame(MsgType::Log, 0, &payload, &mut buf) {
        // Lead with a 0x00: any byte still in the shift register (or a partial frame the
        // silenced writer left behind) would otherwise prefix and corrupt ours. The delimiter
        // flushes the host decoder so our frame stands alone.
        for &b in core::iter::once(&0u8).chain(&buf[..n]) {
            while !USART1.isr().read().txe() {}
            USART1.tdr().write(|w| w.set_dr(b as u16));
        }
        while !USART1.isr().read().tc() {}
    }
}

/// Longest source path kept in a panic record. A dependency's location is an absolute
/// `~/.cargo/registry/src/<index>/<crate>-<ver>/src/…` path (~110 B), enough to push the
/// message itself out of the 192-byte record, so only its tail is kept (`…/<crate>-<ver>/src/…`
/// usually survives).
const PANIC_PATH_MAX: usize = 48;

/// The last ≤ [`PANIC_PATH_MAX`] bytes of `file`, cut at a `/` so it starts on a path component.
fn short_path(file: &str) -> &str {
    if file.len() <= PANIC_PATH_MAX {
        return file;
    }
    // `get`, not checked slices (the bounds are char boundaries): see `clip_str`.
    let tail = file
        .get(clip_start(file, file.len() - PANIC_PATH_MAX)..)
        .unwrap_or(file);
    tail.find('/').and_then(|i| tail.get(i + 1..)).unwrap_or(tail)
}

/// Smallest char boundary of `s` at or after `at` (never splits UTF-8).
fn clip_start(s: &str, mut at: usize) -> usize {
    while at < s.len() && !s.is_char_boundary(at) {
        at += 1;
    }
    at
}

/// SDK panic handler: write the reset-surviving crash breadcrumb, emit one framed error record
/// (if the console is up, i.e. the USB-attached dev case), then **reset**. A field unit recovers
/// service instead of hanging until a battery pull; the breadcrumb re-surfaces the crash on the
/// next boot ([`emit_crash_report`]), so nothing is lost by rebooting. A crash loop is bounded
/// by the [`bootguard`](crate::rt::bootguard): after `BOOT_LOOP_THRESHOLD` fast resets the SDK stops
/// grinding per-boot EEPROM state, and the run length is visible in `system eeprom status`.
///
/// The record is `<message> @ <short path>:<line>`: message first and **clipped, never dropped**
/// ([`Clipper`]): a plain `write!` of the whole `PanicInfo` into a bounded `heapless::String`
/// aborts at the first piece that doesn't fit, so a long (absolute registry) location used to
/// leave neither message nor location in the record.
#[cfg(target_os = "none")]
#[panic_handler]
fn on_panic(info: &PanicInfo) -> ! {
    let mut loc = Clipper::<{ PANIC_PATH_MAX + 16 }>(String::new());
    if let Some(l) = info.location() {
        let _ = write!(loc, " @ {}:{}", short_path(l.file()), l.line());
    }
    let mut msg = Clipper::<MAX_MSG>(String::new());
    let _ = write!(msg, "{}", info.message());
    // Clip the message (at a char boundary) so the location still fits after it.
    let room = MAX_MSG - loc.0.len();
    if msg.0.len() > room {
        let mut end = room;
        while end > 0 && !msg.0.is_char_boundary(end) {
            end -= 1;
        }
        msg.0.truncate(end);
    }
    let _ = msg.0.push_str(&loc.0);
    crate::rt::crashlog::record(crate::rt::crashlog::Kind::Panic, msg.0.as_str());
    blocking_emit_error("panic", msg.0.as_str());
    cortex_m::peripheral::SCB::sys_reset()
}

// HardFault entry: hand-written instead of cortex-m-rt's `#[exception]` trampoline so the handler
// body runs on a **fresh stack**: it reads the faulting PC/LR out of the exception frame first,
// then points MSP back at `_stack_start` (the top of the stack region) and calls
// [`tower_hard_fault`]. A HardFault often lands deep in the call graph; running ~1 KB of handler
// (format buffers, the 272-byte wire frame, the breadcrumb copy) on what is left could push SP
// below the RAM origin, where (under flip-link) the next push faults *inside* the HardFault
// handler and the ARMv6-M core locks up with no breadcrumb. Sound because the handler never
// returns (it resets) and needs nothing from the old stack except the two words copied into r0/r1
// *before* the switch (the frame itself may be overwritten by the new frames afterwards).
// Thread mode uses MSP throughout this SDK; the PSP branch is kept for generality.
//
// What this cannot catch is the overflow itself: if SP is already below the RAM origin, the
// exception entry's own stacking faults and the core locks up before this code runs. That case is
// recovered by an armed IWDG and diagnosed at the next boot from the stack paint (`stack::paint`).
#[cfg(target_os = "none")]
core::arch::global_asm!(
    ".section .text.HardFault,\"ax\",%progbits",
    ".global HardFault",
    ".type HardFault,%function",
    ".thumb_func",
    "HardFault:",
    "mov r0, lr",
    "movs r1, #4",
    "tst r0, r1",
    "bne 1f",
    "mrs r2, MSP",
    "b 2f",
    "1:",
    "mrs r2, PSP",
    "2:",
    "ldr r0, [r2, #24]", // stacked PC
    "ldr r1, [r2, #20]", // stacked LR
    "ldr r2, =_stack_start",
    "mov sp, r2",
    "bl {handler}",
    "b .", // unreachable: the handler resets
    ".ltorg",
    ".size HardFault, . - HardFault",
    handler = sym tower_hard_fault,
);

/// HardFault handler body (entered from the `HardFault` stub above, on a fresh stack): same policy
/// as [`on_panic`]: breadcrumb (with the faulting PC/LR), one blocking framed report when the
/// console is up, then reset. (cortex-m-rt's default handler would spin silently.) The post-reset
/// watchdog question is settled: [`crate::watchdog`] is STOP-aware (its feeder wakes the
/// low-power executor), so apps arm it for the *hang* case, while this path covers the *fault*
/// case.
#[cfg(target_os = "none")]
extern "C" fn tower_hard_fault(pc: u32, lr: u32) -> ! {
    let mut msg = Clipper::<MAX_MSG>(String::new());
    let _ = write!(msg, "HardFault pc={pc:#010x} lr={lr:#010x}");
    crate::rt::crashlog::record(crate::rt::crashlog::Kind::HardFault, msg.0.as_str());
    blocking_emit_error("fault", msg.0.as_str());
    cortex_m::peripheral::SCB::sys_reset()
}

/// Report the previous boot's crash, if the reset-surviving breadcrumb holds one, as one ERROR
/// frame on the `crash` module, emitted through the normal console queue once the manager is
/// up. Called by the [`app!`](crate::app) macro right after the boot banner; also caches the
/// record for `system crash status`.
pub fn emit_crash_report() {
    if let Some(c) = crate::rt::crashlog::take() {
        log::error!(
            target: "crash",
            "previous boot crashed ({}): {}",
            c.kind.as_str(),
            c.message()
        );
    }
}
