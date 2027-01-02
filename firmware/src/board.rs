//! HARDWARIO TOWER Core Module board support.
//!
//! Most apps use [`Board::take`] via the [`app!`](crate::app) macro and never touch the
//! lower-level [`init`]. `take` performs the *always on* setup: clocks, the USB-gated
//! serial [`console`](crate::console), and putting the TMP112 into shutdown (one-shot)
//! mode so it does not free-run and waste power. It then hands the app a [`Board`] of
//! ready-to-use resources.
//!
//! Two board generations are supported, selected at build time. The default is the Core Module
//! r2: its console is USART1 (PA9/PA10) behind the FT231X USB-UART bridge, gated on the bridge's
//! `VBUS_SENSE` (PA12). Feature `core-module-r1` is the first Core Module (BigClown rev 1.x, e.g.
//! rev 1.3): no bridge, the STM32's own USB on PA11/PA12 carries the console as a CDC-ACM serial
//! port ([`console::manager`](crate::console::manager) is then the USB one). Everything else
//! [`Board`] hands out is wired identically on both.

use core::cell::Cell;

use critical_section::Mutex;
use embassy_executor::Spawner;
use embassy_stm32::exti::{ExtiInput, InterruptHandler};
use embassy_stm32::flash::Flash;
use embassy_stm32::gpio::{Flex, Pull, Speed};
use embassy_stm32::i2c::{Config as I2cConfig, I2c, Master};
use embassy_stm32::mode::{Async, Blocking};
use embassy_stm32::peripherals::{
    DMA1_CH6, DMA1_CH7, EXTI0, EXTI2, EXTI4, EXTI5, EXTI13, IWDG, PA0, PA4, PA5, PB0, PB2, PB10, PB11, PB12,
    PB13, PB14, PB15, PC13, PH1, SPI2,
};
use embassy_stm32::rcc::{LsConfig, Sysclk};
use embassy_stm32::time::Hertz;
use embassy_stm32::{Peri, Peripherals, bind_interrupts, interrupt};
use embassy_time::Duration;
use log::LevelFilter;

use crate::drivers::atsha204a;
use crate::drivers::lis2dh12::{self, Lis2dh12};
use crate::drivers::tmp112::{self, Tmp112};
use crate::drivers::ws2812::StripPins;
use crate::i2c::I2cBus;
use crate::radio::device::RadioPins;
use crate::storage::{Nv, Storage};

// PA8 (button), PA12 (VBUS_SENSE, r2 board only) and PA7 (SPIRIT1 nIRQ) are EXTI lines 8/12/7,
// all on EXTI4_15, no line collision (PB6 accel INT1 is line 6, PC13 header INT line 13, also
// here). The PIR Module's DIRECT LINK is PB2 (header P9), line 2, on EXTI2_3; on the module's rev
// 1.1 PB0 (P8), line 0, on EXTI0_1. The Sensor Module's terminals A and B are PA4 and PA5 (header P4
// and P5), lines 4 and 5, on EXTI4_15 (its terminal C, PA6, would share line 6 with the accelerometer).
bind_interrupts!(pub(crate) struct Irqs {
    EXTI0_1 => InterruptHandler<interrupt::typelevel::EXTI0_1>;
    EXTI2_3 => InterruptHandler<interrupt::typelevel::EXTI2_3>;
    EXTI4_15 => InterruptHandler<interrupt::typelevel::EXTI4_15>, EdgeHook;
});

/// Called last in the interrupt of the EXTI lines 4 to 15, for a driver that has to see every edge as it
/// comes, not once its task runs (the Sensor Module's pulse counter). embassy's handler, before it, masks and
/// clears every line that had an edge, whoever waits for it: so a line of the driver's that is masked had one,
/// and the driver unmasks it. (Before embassy's handler, an edge that comes between the two would leave the
/// line masked for good.) A pointer, so an app without such a driver does not carry its code.
pub(crate) static EDGE_HOOK: Mutex<Cell<Hook>> = Mutex::new(Cell::new(None));
type Hook = Option<fn()>;

pub(crate) struct EdgeHook;

impl interrupt::typelevel::Handler<interrupt::typelevel::EXTI4_15> for EdgeHook {
    unsafe fn on_interrupt() {
        if let Some(hook) = critical_section::with(|cs| EDGE_HOOK.borrow(cs).get()) {
            hook();
        }
    }
}
// The USART1 interrupt (console UART) is bound in `console` (`ConsoleIrqs`), which owns
// the UART and rebuilds it dynamically as USB is plugged/unplugged. On the rev 1.3 board the
// USB interrupt is bound in `console::usb` instead, which owns the USB peripheral.

/// Default console verbosity set by [`Board::take`]; lower it at runtime with
/// `log::set_max_level`.
const LOG_LEVEL: LevelFilter = LevelFilter::Trace;

/// The board's I²C2 bus (blocking), every transaction followed by a Sleep for the ATSHA204A. An app
/// has it as [`Board::i2c`].
pub type GuardedI2c = atsha204a::Guard<I2c<'static, Blocking, Master>>;

/// Ready-to-use board resources handed to an app by [`Board::take`].
///
/// The console is already running, and the parts of the board that would draw current on their own are
/// at rest. Build the blocks you need from these.
pub struct Board {
    /// Task spawner for the running executor.
    pub spawner: Spawner,
    /// The LED (PH1, lit by a high level): [`led::init`](crate::led::init).
    pub led: Peri<'static, PH1>,
    /// The button (PA8, high while pressed): [`button::init`](crate::button::init).
    pub button: ExtiInput<'static, Async>,
    /// The I²C2 bus, a `Copy` handle that every driver on it takes: the board's own thermometer
    /// ([`tmp112`], shut down: a reading is a one-shot) and accelerometer
    /// ([`lis2dh12`], powered down), and the modules'.
    pub i2c: I2cBus,
    /// The accelerometer's interrupt line (INT1 on PB6), for tilts and movement.
    pub accel_int: ExtiInput<'static, Async>,
    /// The LED strip's output: [`strip::Strip::new`](crate::strip::Strip::new).
    pub strip: StripPins,
    /// The SPIRIT1 radio: [`Spirit1::new`](crate::radio::Spirit1::new).
    pub radio: RadioPins,
    /// The one shared key-value store over the data EEPROM; see [`storage`](crate::storage).
    /// `Copy`; hand the same handle to `Net`, the [`shell`](crate::shell), and the app at once
    /// (each call locks the one store).
    pub kv: Nv,
    /// Independent watchdog peripheral (**opt-in**). Pass to
    /// [`watchdog::enable`](crate::watchdog::enable) to arm a hardware reset on a firmware hang;
    /// apps that don't want it simply ignore this field. The IWDG runs from the LSI and keeps
    /// counting in STOP, so the feeder must pet it during idle (see the `watchdog` module).
    pub iwdg: Peri<'static, IWDG>,

    // --- The TOWER header's bus lines for plug-in modules (the LCD Module). ---
    /// The header SPI (SPI2 on P12..P15) and its DMA channels; see [`HeaderSpi`].
    pub header_spi: HeaderSpi,
    /// The header `INT` line (PC13), left unconfigured until a module driver claims it; see
    /// [`HeaderInt`].
    pub header_int: HeaderInt,
    /// The PIR Module's lines (header P8 and P9); see [`PirPins`].
    pub pir: PirPins,
    /// The Sensor Module's terminals A and B (header P4 and P5); see [`SensorPins`].
    pub sensor: SensorPins,
    /// Header P0 (PA0): the Power Module's relay ([`power::Relay`](crate::modules::power::Relay)),
    /// or the Battery Module's voltage sense. Not configured at boot.
    pub header_p0: Peri<'static, PA0>,
}

/// The TOWER header's SPI bus: SPI2 on header pins P14 (PB13, SCK), P13 (PB15, MOSI), P12
/// (PB14, MISO) and P15 (PB12, the shared chip select), with SPI2's DMA channels (TX on DMA1_CH7,
/// RX on DMA1_CH6: CH4 and CH5 carry the console). Pass to
/// [`lcd::init`](crate::modules::lcd::init), or build an `Spi` with [`HeaderSpiIrqs`] as the DMA
/// interrupt binding.
pub struct HeaderSpi {
    pub spi: Peri<'static, SPI2>,
    pub sck: Peri<'static, PB13>,
    pub mosi: Peri<'static, PB15>,
    pub miso: Peri<'static, PB14>,
    pub cs: Peri<'static, PB12>,
    pub tx_dma: Peri<'static, DMA1_CH7>,
    pub rx_dma: Peri<'static, DMA1_CH6>,
}

/// The interrupt binding of the header SPI's DMA channels (DMA1_CH6/CH7 share the
/// `DMA1_CHANNEL4_5_6_7` vector, which the r2 board's console also uses, so the console's binding
/// covers them).
#[cfg(not(feature = "core-module-r1"))]
pub use crate::console::ConsoleIrqs as HeaderSpiIrqs;

#[cfg(feature = "core-module-r1")]
bind_interrupts!(
    /// The interrupt binding of the header SPI's DMA channels (DMA1_CH6/CH7).
    pub struct HeaderSpiIrqs {
        DMA1_CHANNEL4_5_6_7 => embassy_stm32::dma::InterruptHandler<DMA1_CH6>,
            embassy_stm32::dma::InterruptHandler<DMA1_CH7>;
    }
);

/// The TOWER header's `INT` line (PC13, EXTI line 13): an active-low, open-drain interrupt that
/// modules share (the LCD Module's APDS-9960 gesture sensor drives it). Not configured at boot,
/// so an app that doesn't use it leaves the pin in its reset (analog, lowest power) state.
pub struct HeaderInt {
    pin: Peri<'static, PC13>,
    exti: Peri<'static, EXTI13>,
}

impl HeaderInt {
    /// The line as an EXTI input with the internal pull-up (the idle level of an open-drain
    /// line), able to wake the MCU from STOP.
    pub fn into_input(self) -> ExtiInput<'static, Async> {
        ExtiInput::new(self.pin, self.exti, Pull::Up, Irqs)
    }
}

/// The PIR Module's lines on the TOWER header: P8 (PB0) to the detector's SERIN input and P9 (PB2)
/// to its DIRECT LINK output, or the other way round on the module's rev 1.1, so both come with
/// their EXTI line for DIRECT LINK's motion interrupt. Pass to
/// [`pir::Pir::new`](crate::modules::pir::Pir::new). Not configured at boot: an app that doesn't use them
/// leaves both pins in their reset (analog) state.
pub struct PirPins {
    pub p8: Peri<'static, PB0>,
    pub p9: Peri<'static, PB2>,
    pub exti_p8: Peri<'static, EXTI0>,
    pub exti_p9: Peri<'static, EXTI2>,
}

/// The Sensor Module's terminals on the TOWER header: A is P4 (PA4), B is P5 (PA5), each with its EXTI
/// line. Pass to [`sensor::Line::new`](crate::modules::sensor::Line::new). Not configured at boot: an app
/// that doesn't use them leaves both pins in their reset (analog) state.
pub struct SensorPins {
    pub a: Peri<'static, PA4>,
    pub b: Peri<'static, PA5>,
    pub exti_a: Peri<'static, EXTI4>,
    pub exti_b: Peri<'static, EXTI5>,
}

impl Board {
    /// Initialise the board and return its resources; [`boot::start`](crate::rt::boot::start) calls it,
    /// once. Performs the always-on setup: clocks, the serial console, TMP112 shutdown, and **USB-aware
    /// power management** (see below).
    ///
    /// The USB-presence-gated [`console::manager`](crate::console::manager) is spawned
    /// automatically, so every app gets the same low-power policy without wiring it up:
    /// the console UART is up (and interrupts responsive) while USB is connected, and is
    /// torn down when unplugged so the executor can reach STOP and idle at µA. On the rev 1.3
    /// board (feature `core-module-r1`) the same holds for its USB CDC-ACM console.
    pub fn take(spawner: Spawner) -> Self {
        let mut p = init();

        crate::console::install_logger(LOG_LEVEL);

        // Dynamic, USB-presence-gated console (r2 board). An *enabled* USART holds STOP off
        // (`power::clock_needed`), so a permanently-on console would keep the executor out of STOP
        // forever: an unplugged node would burn ~3.5 mA (WFI at 16 MHz) instead of idling at µA. So
        // the console UART is owned by [`console::manager`], which builds it while USB is present and
        // **drops** it on unplug (which turns its clock off). `VBUS_SENSE` (PA12) is the gate: EXTI
        // line 12 wakes the MCU out of STOP on plug-in to bring the console back.
        // Pull-down so the sense line reads a defined low when unplugged (no false "USB
        // present" from a floating pin). When plugged, the FT231X drives PA12 high via its
        // CBUS3 output (a push-pull ~3.3 V logic level, not a 5 V divider), but only tens
        // of ms after power-up; the manager's VBUS poll covers that late assertion. PA12 is
        // also the USB DP pin, used here purely as a VBUS_SENSE GPIO (no USB peripheral).
        #[cfg(not(feature = "core-module-r1"))]
        {
            let vbus = ExtiInput::new(p.PA12, p.EXTI12, Pull::Down, Irqs);
            // DMA1_CH4 (TX) + DMA1_CH5 (RX) back the console UART, a different channel group from
            // the WS2812 strip's DMA1_CH3, so both coexist on DMA (overrun-proof console RX).
            spawner.spawn(
                crate::console::manager(p.USART1, p.PA9, p.PA10, p.DMA1_CH4, p.DMA1_CH5, vbus).unwrap(),
            );
        }
        // Rev 1.3 board: no bridge and no VBUS line. The console is a USB CDC-ACM serial port on
        // the STM32's own USB (PA11 = D-, PA12 = D+), brought up only while a host is there, found
        // by probing D+ while the USB peripheral is off (`console::usb`). Same STOP policy: the
        // USB clock is on for a session, which holds STOP off, and off between sessions.
        #[cfg(feature = "core-module-r1")]
        spawner.spawn(crate::console::manager(p.USB, p.PA11, p.PA12).unwrap());

        // I2C2 sensor bus: quiesce every device on it so the bus costs ~no idle current
        // (each may be absent on some boards, so NACKs are ignored). Order matters: the
        // ATSHA sleep is the LAST bus op, since any I2C traffic can re-wake it.
        let mut i2c_config = I2cConfig::default();
        i2c_config.frequency = Hertz::khz(100);
        // For a whole transaction, of which the longest (the CO2 Module's 49-byte reply) takes 5 ms.
        // The transfers block: embassy's default, 1 s, stopped the whole firmware that long for each
        // one on a stuck bus. SMBus parts, which reset themselves, wait 25 to 35 ms.
        i2c_config.timeout = I2C_TIMEOUT;
        i2c_bus_clear(p.PB10.reborrow(), p.PB11.reborrow());
        let mut i2c = I2c::new_blocking(p.I2C2, p.PB10, p.PB11, i2c_config);

        // TMP112 → shutdown (one-shot) so it doesn't free-run.
        let _ = Tmp112::new(&mut i2c, tmp112::ADDR_VPLUS).shutdown();

        // LIS2DH12 accelerometer → power-down (CTRL_REG1 = 0x00). Its POR default is
        // already power-down (~0.5 µA), but a prior configuration can persist across a
        // warm reset, so force it; the board wires only the accel's INT line, never
        // configures the part.
        let _ = Lis2dh12::new(&mut i2c, lis2dh12::ADDR).shutdown();

        // An attached LCD Module keeps its state across an MCU reset (it is powered from the
        // header): a gesture sensor left running draws hundreds of µA, a display select left
        // asserted 330 µA. Park both, whatever app runs now (each step checks the chip first).
        crate::modules::lcd::park(&mut i2c);

        // ATSHA204A crypto → Sleep (the last raw bus op, since any I2C traffic can re-wake
        // it). From here on the app's bus is wrapped in `atsha204a::Guard`, so every subsequent
        // transaction re-sleeps it automatically; no app has to remember.
        atsha204a::sleep(&mut i2c);

        Board {
            spawner,
            led: p.PH1,
            // The line is pulled down externally, and a press drives it high.
            button: ExtiInput::new(p.PA8, p.EXTI8, Pull::Down, Irqs),
            i2c: I2cBus::share(atsha204a::Guard::new(i2c)),
            // LIS2DH12 INT1 (PB6): active-high push-pull, so pull-down + rising edge.
            accel_int: ExtiInput::new(p.PB6, p.EXTI6, Pull::Down, Irqs),
            strip: StripPins {
                timer: p.TIM2,
                data: p.PA1,
                dma: p.DMA1_CH3,
            },
            radio: RadioPins {
                spi: p.SPI1,
                sck: p.PB3,
                mosi: p.PB5,
                miso: p.PB4,
                cs: p.PA15,
                sdn: p.PB7,
                irq: ExtiInput::new(p.PA7, p.EXTI7, Pull::Up, Irqs),
            },
            kv: Nv::install(Storage::new(Flash::new_blocking(p.FLASH))),
            iwdg: p.IWDG,

            header_spi: HeaderSpi {
                spi: p.SPI2,
                sck: p.PB13,
                mosi: p.PB15,
                miso: p.PB14,
                cs: p.PB12,
                tx_dma: p.DMA1_CH7,
                rx_dma: p.DMA1_CH6,
            },
            header_int: HeaderInt {
                pin: p.PC13,
                exti: p.EXTI13,
            },
            pir: PirPins {
                p8: p.PB0,
                p9: p.PB2,
                exti_p8: p.EXTI0,
                exti_p9: p.EXTI2,
            },
            sensor: SensorPins {
                a: p.PA4,
                b: p.PA5,
                exti_a: p.EXTI4,
                exti_b: p.EXTI5,
            },
            header_p0: p.PA0,
        }
    }
}

/// Initialise clocks and low-power config for the Core Module, returning the
/// peripherals. (Used by [`Board::take`]; call directly only for custom setups.)
///
/// - **sysclk = HSI16 (16 MHz)**: fast enough for WS2812 PWM; only affects
///   run-mode current, STOP-mode idle is unchanged (clock off).
/// - **RTC ← LSE** (32.768 kHz crystal): the STOP-mode timekeeper / wake source; the
///   [`timebase`](crate::rt::timebase) runs on the same crystal.
/// - **debug clock gated in STOP** for real low-power current.
pub fn init() -> Peripherals {
    // First of all (rev 1.3 board): a requested reboot into the ROM bootloader goes there now,
    // from the reset state; see `sysboot`.
    #[cfg(feature = "core-module-r1")]
    crate::rt::sysboot::on_boot();

    // Snapshot RCC_CSR (RTC-domain state + hardware reset-cause flags) BEFORE embassy's clock
    // init touches it, then clear the sticky reset flags so every boot reports its own cause.
    // Boot forensics: shows whether the LSE/RTC domain survived the reset and which hardware
    // reset fired. (Added for the 2026-07-05 bimodal-boot investigation, where it RULED OUT
    // the LSE/backup domain: every slow boot inherited a fully-matched domain + pin reset;
    // the proven cause is the EEPROM KV compaction CPU stall in init_session, ≈5.2 s, see
    // docs/firmware/storage.md. Kept: cheap, and reset-cause + domain state are generally useful.)
    // Read it back with [`preinit_csr`]; `bench/lse_probe.rs` decodes and logs it each boot.
    let csr = embassy_stm32::pac::RCC.csr().read();
    PREINIT_CSR.store(csr.0, core::sync::atomic::Ordering::Relaxed);
    embassy_stm32::pac::RCC.csr().modify(|w| w.set_rmvf(true));

    let mut config = embassy_stm32::Config::default();
    config.rcc.hsi = true;
    config.rcc.sys = Sysclk::HSI;
    config.rcc.ls = LsConfig::default_lse();
    // The LSE drive stays at `default_lse()`'s MediumHigh. (Swept Low/MediumHigh/High on the bench
    // 2026-07-05: higher trades ~0.1-0.5 µA of STOP current for oscillation robustness, and has NO
    // effect on the ~5.2 s bimodal-boot delay, which is the KV compaction stall.)
    // No HSI48 on the r2 board: only the RNG runs on it, and `rng::trng_words` starts it for the draw.
    // (embassy's default is `Some`: it would start HSI48 and wait for it after every RTC wake, and
    // leave `EN_VREFINT` set, which keeps VREFINT on in STOP and is not allowed there with the
    // executor's `ULP`: RM0367, SYSCFG_CFGR3.)
    #[cfg(not(feature = "core-module-r1"))]
    {
        config.rcc.hsi48 = None;
    }
    // Rev 1.3 board: the USB console's 48 MHz comes from HSI48 (crystal-less USB; the CRS trims it
    // to the host's SOF during a session, see `console::usb`). HSI48 itself is already on: the
    // default `rcc.hsi48` is `Some`. Its CRS sync stays off here (`sync_from_usb`): there is no SOF
    // to trim to outside of a session.
    #[cfg(feature = "core-module-r1")]
    {
        config.rcc.mux.clk48sel = embassy_stm32::rcc::mux::Clk48sel::HSI48;
    }
    config.enable_debug_during_sleep = false;
    let p = embassy_stm32::init(config);
    crate::rt::timebase::init();
    p
}

/// Raw `RCC_CSR` as sampled by [`init`] before embassy's clock init ran: the RTC-domain
/// state the boot *inherited* (LSEON/LSERDY/LSEDRV/RTCSEL/RTCEN) plus this reset's cause
/// flags (PIN/POR/SFT/IWDG/…; cleared right after sampling, so they are per-boot). Decode
/// with `embassy_stm32::pac::rcc::regs::Csr(raw)`.
pub fn preinit_csr() -> u32 {
    PREINIT_CSR.load(core::sync::atomic::Ordering::Relaxed)
}

/// See [`preinit_csr`].
static PREINIT_CSR: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// Base of the STM32L0's factory-programmed 96-bit unique device ID (RM0367 §28.2 "Unique
/// device ID registers (96 bits)"; `UID_BASE` = `0x1FF8_0050` in ST's CMSIS header for the
/// STM32L083xx, also embassy-stm32's metapac `UID` address for this chip).
const UID_BASE: usize = 0x1FF8_0050;
/// Offsets of the three ID words `U_ID[31:0]`, `U_ID[63:32]`, `U_ID[95:64]` from [`UID_BASE`]. **Not
/// contiguous on the L0**: the third word sits at `+0x14` (ST's `HAL_GetUIDw2`), with other
/// factory data in between. embassy-stm32 0.6.0's `uid::uid()` (on stm32-metapac 21) reads 12
/// contiguous bytes, so on this family it returns the word at `+0x08` instead of `U_ID[95:64]`:
/// don't use it here. Fixed upstream in stm32-data (embassy-rs/stm32-data#893 gives the L0/L1 `UID`
/// block these offsets); once the firmware is on an embassy-stm32 release built on it,
/// `embassy_stm32::uid::uid()` returns the same 12 bytes and this can go.
const UID_OFFSETS: [usize; 3] = [0x00, 0x04, 0x14];

/// The MCU's 96-bit factory unique device ID as its three 32-bit words, `U_ID[31:0]` first (read
/// from [`UID_OFFSETS`]). This is the device identity: stable for the life of the chip and
/// unique per STM32 (lot, wafer and position on the wafer). It is the STM32's ID, **not** the
/// on-board ATSHA204A's serial number, which the SDK deliberately does not use as an identity.
#[must_use]
pub fn unique_id_words() -> [u32; 3] {
    // SAFETY: word-aligned addresses in the always-readable factory system-memory area (the same
    // ones ST's HAL reads); read-only, no side effects.
    UID_OFFSETS.map(|off| unsafe { core::ptr::read_volatile((UID_BASE + off) as *const u32) })
}

/// The MCU's 96-bit factory unique device ID as 12 bytes: the three words of
/// [`unique_id_words`] in that order, each little-endian (the ID's byte order in memory).
#[must_use]
pub fn unique_id() -> [u8; 12] {
    let mut out = [0u8; 12];
    for (dst, w) in out.as_chunks_mut::<4>().0.iter_mut().zip(unique_id_words()) {
        *dst = w.to_le_bytes();
    }
    out
}

/// Displays the unique ID as `XXXXXXXX-XXXXXXXX-XXXXXXXX`: the three words of
/// [`unique_id_words`] in hex, `U_ID[31:0]` first (the `uid:` line of `system status` and
/// the push button's pairing log line).
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct UniqueId(pub [u32; 3]);

impl UniqueId {
    /// This chip's ID.
    #[must_use]
    pub fn read() -> Self {
        Self(unique_id_words())
    }
}

impl core::fmt::Display for UniqueId {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let [a, b, c] = self.0;
        write!(f, "{a:08X}-{b:08X}-{c:08X}")
    }
}

/// This unit's stable 32-bit radio address, derived from the STM32's 96-bit unique device ID
/// ([`unique_id`]): CRC-32/IEEE over the ID, clamped to never be 0 (`0` is the "gateway not yet
/// known" dest in the pairing JOIN_REQ, and the "unset / auto" sentinel of the
/// [`addr` setting](crate::settings::ADDR)). Collisions across a fleet
/// are birthday-bounded (~2⁻³² per pair), acceptable for network addressing; an
/// operator can pin an explicit or random address instead (`system settings set addr`).
pub fn unique_id32() -> u32 {
    let addr = tower_protocol::crc::crc32_ieee(&unique_id());
    if addr == 0 { 1 } else { addr }
}

/// The longest an I²C2 transaction may take.
const I2C_TIMEOUT: Duration = Duration::from_millis(25);

/// Make the I²C2 bus usable again after a transaction that did not end as it should (a slave holds
/// SDA, a glitch was taken for a START, arbitration was lost): without this the later ones fail, too,
/// some of them for good. Called before each transaction; a bus at rest, nearly always, costs three
/// register reads.
///
/// Not inlined: the drivers call it from some forty bursts ([`I2cBus::raw`](crate::i2c::I2cBus::raw)).
#[inline(never)]
pub(crate) fn i2c_recover() {
    use embassy_stm32::pac;
    let (i2c, gpio) = (pac::I2C2, pac::GPIOB);
    let cr2 = i2c.cr2().read();
    // Nothing is on the bus between two (blocking) transactions. What is left over: BUSY; a START
    // that could not be sent; a STOP that embassy asks for after it has reset the peripheral for a
    // lost arbitration, and that would end the next transaction as it begins; SDA low, held by a
    // slave that was cut off in a byte.
    let sda_low = gpio.idr().read().idr(11) == pac::gpio::vals::Idr::LOW;
    if !(i2c.isr().read().busy() || cr2.start() || cr2.stop() || sda_low) {
        return;
    }
    // The peripheral's own reset (RM0367, "Software reset"): PE low for three APB cycles at least,
    // which reading it back takes. The configuration stays.
    i2c.cr1().modify(|w| w.set_pe(false));
    while i2c.cr1().read().pe() {}
    cortex_m::asm::delay(8);
    // SAFETY: the bus's two pins, borrowed from the I2C driver that owns them: its caller is about to
    // use the bus and holds it exclusively, and the pins are the peripheral's again below.
    let (scl, sda) = unsafe { (PB10::steal(), PB11::steal()) };
    i2c_bus_clear(scl, sda);
    critical_section::with(|_| {
        for pin in [10, 11] {
            gpio.pupdr()
                .modify(|w| w.set_pupdr(pin, pac::gpio::vals::Pupdr::FLOATING));
            gpio.otyper()
                .modify(|w| w.set_ot(pin, pac::gpio::vals::Ot::OPEN_DRAIN));
            gpio.moder()
                .modify(|w| w.set_moder(pin, pac::gpio::vals::Moder::ALTERNATE));
        }
    });
    i2c.cr1().modify(|w| w.set_pe(true));
}

/// Free the I²C2 bus if a slave holds SDA low: at boot, a device that was mid-byte when a warm
/// reset hit the MCU still drives a 0, waiting for clocks that will never come, and every later
/// transaction then fails until a power cycle (an accelerometer interrupt latched behind such a
/// bus can never be cleared). The I²C-bus specification's "bus clear" (UM10204): clock SCL nine
/// times, by when the slave has let SDA go, with a STOP in every one. A free bus (SDA high, the normal
/// case) is not touched. The pins are released (disconnected) when this returns, for the I²C
/// peripheral to take over.
#[inline(never)]
fn i2c_bus_clear(scl: Peri<'_, PB10>, sda: Peri<'_, PB11>) {
    // Half an SCL period at the bus's 100 kHz.
    const HALF: Duration = Duration::from_micros(5);
    let mut sda = Flex::new(sda);
    sda.set_high();
    sda.set_as_input_output_pull(Speed::Low, Pull::Up); // released: reads the bus
    embassy_time::block_for(HALF);
    if sda.is_high() {
        return;
    }
    let mut scl = Flex::new(scl);
    scl.set_high();
    scl.set_as_input_output_pull(Speed::Low, Pull::Up);
    // All nine: SDA going high is only a 1 in the slave's byte, and over the 0 after it no STOP can be
    // sent. After nine, one of them was the acknowledge bit, not acknowledged, and the slave let go.
    //
    // SDA follows SCL half a period later, so it rises while SCL is high: a STOP, as soon as the slave
    // lets it through. A slave that was being written to, and held SDA low for its acknowledge, would
    // take nine clocks without one for another byte, 0xFF: a relay expander, for all its outputs.
    // (Linux's recovery does the same, `i2c_generic_scl_recovery`.)
    for _ in 0..9 {
        scl.set_low();
        embassy_time::block_for(HALF);
        sda.set_low();
        embassy_time::block_for(HALF);
        scl.set_high();
        embassy_time::block_for(HALF);
        sda.set_high();
        embassy_time::block_for(HALF);
    }
}
