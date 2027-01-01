//! A board's side: the link to the [world](crate::world), the time driver and the executor's loop, in
//! place of the SDK's `timebase` and `executor`.
//!
//! The process has one thread and works only between a reply of the world and its next question, so the
//! state here needs no lock.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::io::{BufReader, Stdin};
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::Waker;

use critical_section::Mutex;
use embassy_executor::{Spawner, raw};
use embassy_time_driver::{Driver, TICK_HZ, time_driver_impl};
use embassy_time_queue_utils::Queue;

use crate::link::{self, Boot, Call, Random, Reply, Request};

/// What a look at the run queue costs, in µs of CPU time: it also keeps a task that only yields from
/// holding the time.
const POLL_US: u64 = 25;
/// Programming a word of the EEPROM (erase and program; the datasheet's typical time).
pub const PROGRAM_US: u64 = 3_200;

struct Host {
    input: BufReader<Stdin>,
    boot: Boot,
    /// The world's time, with what the CPU has worked since the last reply.
    now: u64,
    pins: u8,
    console: VecDeque<u8>,
    random: Random,
    pin_wakers: Vec<(u8, Waker)>,
    console_waker: Option<Waker>,
    /// The watchdog: its timeout and when it fires.
    watchdog: Option<(u64, u64)>,
}

thread_local! {
    static HOST: RefCell<Option<Host>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut Host) -> R) -> R {
    HOST.with_borrow_mut(|h| f(h.as_mut().expect("a board's process, started by a World")))
}

impl Host {
    /// The board's side of the pipe is its standard error: unlike the standard output it has no buffer,
    /// so a message goes out in one write.
    fn tell(&self, call: Call) {
        let request = Request { at: self.now, call };
        if link::send(&mut std::io::stderr().lock(), &request).is_err() {
            std::process::exit(0); // the world is gone
        }
    }

    fn ask(&mut self, call: Call) -> Vec<u8> {
        self.tell(call);
        let Ok(reply) = link::receive::<Reply>(&mut self.input) else {
            std::process::exit(0);
        };
        self.now = self.now.max(reply.now);
        let changed = self.pins ^ reply.pins;
        self.pins = reply.pins;
        self.pin_wakers.retain(|(pin, waker)| {
            let keep = pin & changed == 0;
            if !keep {
                waker.wake_by_ref();
            }
            keep
        });
        reply.data
    }
}

/// Take the board's state from the world. First thing in the process.
pub fn start() -> Boot {
    let mut input = BufReader::new(std::io::stdin());
    let boot: Boot = link::receive(&mut input).expect("started by a World");
    let host = Host {
        input,
        now: boot.now,
        pins: boot.pins,
        console: VecDeque::new(),
        random: Random(boot.seed),
        pin_wakers: Vec::new(),
        console_waker: None,
        watchdog: None,
        boot: boot.clone(),
    };
    HOST.set(Some(host));
    std::panic::set_hook(Box::new(|info| {
        let text = info.to_string();
        // Not through `with`: the panic may have come from in there.
        let request = Request {
            at: 0,
            call: Call::Panic(text),
        };
        let _ = link::send(&mut std::io::stderr().lock(), &request);
        std::thread::sleep(std::time::Duration::from_secs(60)); // until the world ends the process
    }));
    boot
}

/// The CPU works for this long.
pub fn advance(us: u64) {
    with(|h| h.now += us);
}

pub fn uid() -> [u32; 3] {
    with(|h| h.boot.uid)
}

pub fn resets() -> u32 {
    with(|h| h.boot.resets)
}

/// A number from the hardware generator.
pub fn random() -> u64 {
    with(|h| h.random.draw())
}

pub(crate) fn key_loaded(key: &[u8; 16]) {
    // (The world opens frames with the same code, and is no board.)
    HOST.with_borrow(|h| {
        if let Some(h) = h {
            h.tell(Call::Key(*key));
        }
    });
}

/// The time of a transfer at 4 MHz, with the chip select's (`firmware/src/radio/spi.rs`).
fn spi_time(bytes: usize) -> u64 {
    6 + 2 * bytes as u64
}

/// A transfer to the SPIRIT1 that reads.
pub fn spi_read(out: &[u8]) -> Vec<u8> {
    with(|h| {
        h.now += spi_time(out.len());
        h.ask(Call::Read(out.to_vec()))
    })
}

/// A transfer that writes registers or the FIFO, or a command.
pub fn spi_write(out: &[u8]) {
    with(|h| {
        h.now += spi_time(out.len());
        h.tell(Call::Write(out.to_vec()));
    });
}

pub(crate) fn shutdown(on: bool) {
    with(|h| h.tell(Call::Shutdown(on)));
}

pub fn pin(pin: u8) -> bool {
    with(|h| h.pins & pin != 0)
}

pub(crate) fn wait_pin(pin: u8, waker: &Waker) {
    with(|h| {
        if !h.pin_wakers.iter().any(|(p, w)| *p == pin && w.will_wake(waker)) {
            h.pin_wakers.push((pin, waker.clone()));
        }
    });
}

pub(crate) fn console_write(bytes: &[u8]) {
    with(|h| h.tell(Call::Console(bytes.to_vec())));
}

pub(crate) fn console_read(out: &mut [u8], waker: &Waker) -> usize {
    with(|h| {
        let n = out.len().min(h.console.len());
        for (to, from) in out.iter_mut().zip(h.console.drain(..n)) {
            *to = from;
        }
        if n == 0 {
            h.console_waker = Some(waker.clone());
        }
        n
    })
}

pub(crate) fn eeprom_read(offset: usize, out: &mut [u8]) {
    with(|h| out.copy_from_slice(&h.boot.eeprom[offset..offset + out.len()]));
}

pub(crate) fn eeprom_program(offset: usize, word: [u8; 4]) {
    with(|h| {
        h.boot.eeprom[offset..offset + 4].copy_from_slice(&word);
        h.ask(Call::Program {
            offset: offset as u32,
            word,
        });
    });
}

/// (Re)start the watchdog, with a new timeout if one is given.
pub fn watchdog(timeout_us: Option<u64>) {
    with(|h| {
        if let Some(timeout) = timeout_us.or(h.watchdog.map(|(t, _)| t)) {
            h.watchdog = Some((timeout, h.now + timeout));
        }
    });
}

pub fn reset() -> ! {
    end(false)
}

fn end(watchdog: bool) -> ! {
    with(|h| h.ask(Call::Reset { watchdog }));
    std::process::exit(0)
}

/// Nothing to do: until `until`, a pin or a byte.
fn sleep(until: Option<u64>) {
    let fired = with(|h| {
        let fires = h.watchdog.map(|(_, at)| at);
        let until = [until, fires].into_iter().flatten().min();
        let bytes = h.ask(Call::Sleep(until));
        if !bytes.is_empty() {
            h.console.extend(bytes);
            if let Some(waker) = h.console_waker.take() {
                waker.wake();
            }
        }
        fires.is_some_and(|at| h.now >= at)
    });
    if fired {
        end(true);
    }
}

// --- time ------------------------------------------------------------------------------------------

/// Periods of the board's crystal since the world's beginning: it runs through a reset.
fn crystal(us: u64, hz: u64, ppb: i32) -> u64 {
    let billion = 1_000_000_000_i128;
    let rate = i128::from(hz) * (billion + i128::from(ppb));
    (i128::from(us) * rate / (1_000_000 * billion)) as u64
}

/// The crystal, divided to `hz` (the RTC).
pub fn rtc(hz: u64) -> u64 {
    with(|h| crystal(h.now, hz, h.boot.ppb))
}

struct TimeDriver {
    queue: Mutex<RefCell<Queue>>,
}

time_driver_impl!(static DRIVER: TimeDriver = TimeDriver {
    queue: Mutex::new(RefCell::new(Queue::new())),
});

impl Driver for TimeDriver {
    fn now(&self) -> u64 {
        // embassy's time begins at the boot.
        with(|h| crystal(h.now, TICK_HZ, h.boot.ppb) - crystal(h.boot.now, TICK_HZ, h.boot.ppb))
    }

    fn schedule_wake(&self, at: u64, waker: &Waker) {
        critical_section::with(|cs| {
            self.queue.borrow_ref_mut(cs).schedule_wake(at, waker);
        });
    }
}

/// Wake the tasks that are due; the world's time of the next one.
fn next_alarm() -> Option<u64> {
    let now = DRIVER.now();
    let next = critical_section::with(|cs| DRIVER.queue.borrow_ref_mut(cs).next_expiration(now));
    if next == u64::MAX {
        return None;
    }
    // The first µs at which the crystal has got there.
    let (begin, ppb) = with(|h| (crystal(h.boot.now, TICK_HZ, h.boot.ppb), h.boot.ppb));
    let ticks = i128::from(begin + next);
    let billion = 1_000_000_000_i128;
    let rate = i128::from(TICK_HZ) * (billion + i128::from(ppb));
    let us = (ticks * 1_000_000 * billion + rate - 1) / rate;
    Some(us as u64)
}

// --- the executor ----------------------------------------------------------------------------------

static PENDING: AtomicBool = AtomicBool::new(true);

#[unsafe(export_name = "__pender")]
fn pender(_: *mut ()) {
    PENDING.store(true, Ordering::Relaxed);
}

/// Run the program's tasks for ever: what is ready first, then sleep.
pub fn run(init: impl FnOnce(Spawner)) -> ! {
    thread_local! {
        static EXECUTOR: Cell<Option<&'static raw::Executor>> = const { Cell::new(None) };
    }
    let executor: &'static raw::Executor = Box::leak(Box::new(raw::Executor::new(std::ptr::null_mut())));
    EXECUTOR.set(Some(executor));
    init(executor.spawner());
    loop {
        while PENDING.swap(false, Ordering::Relaxed) {
            advance(POLL_US);
            // SAFETY: called from this one thread and not from within a task.
            unsafe { executor.poll() };
        }
        let next = next_alarm();
        if !PENDING.load(Ordering::Relaxed) {
            sleep(next);
        }
    }
}
