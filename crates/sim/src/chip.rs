//! The SPIRIT1 as the firmware's driver (`firmware/src/radio/device.rs`) sees it: a register file, the
//! states, the two FIFOs and the interrupt line, behind the SPI bus. Its frames go through the world.

use crate::radio::regs;

/// The chip's crystal and reference divider (`firmware/src/radio/config.rs`).
const F_XO: u64 = 50_000_000;
/// The FIFOs' size.
const FIFO: usize = 96;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Shutdown,
    Standby,
    Sleep,
    Ready,
    Rx,
    Tx,
}

/// What a transfer has set off in the air.
#[derive(PartialEq, Eq, Debug)]
pub enum Action {
    None,
    /// The receiver was turned on.
    Listen,
    /// A frame goes out.
    Send(Vec<u8>),
    /// The receiver or the transmitter was turned off.
    Stop,
}

pub struct Chip {
    regs: [u8; 256],
    pub state: State,
    /// The events since they were last read.
    events: u32,
    tx: Vec<u8>,
    rx: Vec<u8>,
}

impl Default for Chip {
    fn default() -> Self {
        Self::new()
    }
}

impl Chip {
    pub fn new() -> Self {
        Self {
            regs: [0; 256],
            state: State::Shutdown,
            events: 0,
            tx: Vec::new(),
            rx: Vec::new(),
        }
    }

    /// The shutdown line; what the registers held is lost.
    pub fn shutdown(&mut self, on: bool) {
        if on {
            *self = Self::new();
        } else if self.state == State::Shutdown {
            self.state = State::Ready;
            self.regs[usize::from(regs::DEVICE_INFO1_PARTNUM)] = regs::EXPECT_PARTNUM;
            self.regs[usize::from(regs::DEVICE_INFO0_VERSION)] = regs::EXPECT_VERSION;
        }
    }

    /// The level of the interrupt line: low while an event that is not masked waits to be read.
    pub fn irq(&self) -> bool {
        if self.state == State::Shutdown {
            return true; // the board's pull-up
        }
        let at = usize::from(regs::IRQ_MASK3);
        let mask = u32::from_be_bytes(self.regs[at..at + 4].try_into().unwrap());
        self.events & mask == 0
    }

    pub fn raise(&mut self, events: u32) {
        self.events |= events;
    }

    /// The carrier, in Hz.
    pub fn frequency(&self) -> u64 {
        let r = |a: u8| u64::from(self.regs[usize::from(a)]);
        let synt =
            (r(regs::SYNT3) & 0x1F) << 21 | r(regs::SYNT2) << 13 | r(regs::SYNT1) << 5 | r(regs::SYNT0) >> 3;
        // SYNT = f * 2^18 * (B / 2) * D / f_XO, with B = 6 and D = 2.
        synt * F_XO / ((1 << 18) * 6) + r(regs::CHNUM) * r(regs::CHSPACE) * F_XO / (1 << 15)
    }

    /// The transmitter's power in dBm: +12 at the highest step of its table, about 6 dB a step.
    pub fn power(&self) -> i32 {
        12 - 6 * (7 - i32::from(self.regs[usize::from(regs::PA_POWER0)] & 7))
    }

    /// The signal level, in dBm, held in the register from now on.
    pub fn latch_rssi(&mut self, dbm: i32) {
        self.regs[usize::from(regs::RSSI_LEVEL)] = ((dbm + 130) * 2).clamp(0, 255) as u8;
    }

    /// A frame came in whole: into the FIFO.
    pub fn received(&mut self, frame: &[u8]) {
        self.rx = frame.to_vec();
        let len = usize::from(regs::RX_PCKT_LEN1);
        self.regs[len..len + 2].copy_from_slice(&(frame.len() as u16).to_be_bytes());
        self.regs[usize::from(regs::LINK_QUALIF2_PQI)] = 0x60;
        self.regs[usize::from(regs::LINK_QUALIF1_SQI)] = 0x20;
        self.state = State::Ready;
        self.raise(regs::IRQ_RX_DATA_READY);
    }

    fn state_code(&self) -> u8 {
        match self.state {
            State::Shutdown => 0,
            State::Standby => regs::STATE_STANDBY,
            State::Sleep => regs::STATE_SLEEP,
            State::Ready => regs::STATE_READY,
            State::Rx => regs::STATE_RX,
            State::Tx => regs::STATE_TX,
        }
    }

    /// One transfer on the bus: what comes back, and what it set off.
    pub fn transfer(&mut self, out: &[u8]) -> (Vec<u8>, Action) {
        let mut back = vec![0; out.len()];
        if self.state == State::Shutdown || out.len() < 2 {
            return (back, Action::None);
        }
        let status = self.state_code() << 1 | 1;
        back[0] = status;
        let mut action = Action::None;
        match (out[0], out[1]) {
            (regs::COMMAND, command) => action = self.command(command),
            (regs::WRITE, regs::FIFO) => self.tx.extend_from_slice(&out[2..]),
            (regs::WRITE, at) => {
                for (i, &b) in out[2..].iter().enumerate() {
                    self.regs[usize::from(at) + i] = b;
                }
            }
            (regs::READ, regs::FIFO) => {
                let n = (out.len() - 2).min(self.rx.len());
                back[2..2 + n].copy_from_slice(&self.rx[..n]);
                self.rx.drain(..n);
            }
            (regs::READ, at) => {
                self.regs[usize::from(regs::MC_STATE0)] = status;
                self.regs[usize::from(regs::LINEAR_FIFO_STATUS1_TX)] = self.tx.len() as u8;
                self.regs[usize::from(regs::LINEAR_FIFO_STATUS0_RX)] = self.rx.len() as u8;
                let events = usize::from(regs::IRQ_STATUS3);
                self.regs[events..events + 4].copy_from_slice(&self.events.to_be_bytes());
                let at = usize::from(at);
                back[2..].copy_from_slice(&self.regs[at..at + out.len() - 2]);
                if at <= events && at + out.len() - 2 >= events + 4 {
                    self.events = 0; // read and reset
                }
            }
            (header, _) => panic!("SPIRIT1: unknown SPI header {header:#04x}"),
        }
        (back, action)
    }

    fn command(&mut self, command: u8) -> Action {
        let was_on = matches!(self.state, State::Rx | State::Tx);
        match command {
            regs::CMD_TX if self.state == State::Ready => {
                let len = usize::from(regs::PCKTLEN1);
                let len = usize::from(u16::from_be_bytes([self.regs[len], self.regs[len + 1]]));
                assert!(
                    len == self.tx.len() && len <= FIFO,
                    "SPIRIT1: a frame of {len} bytes, {} in the FIFO",
                    self.tx.len()
                );
                self.state = State::Tx;
                return Action::Send(std::mem::take(&mut self.tx));
            }
            regs::CMD_RX if matches!(self.state, State::Ready | State::Rx) => {
                self.state = State::Rx;
                return Action::Listen;
            }
            regs::CMD_READY if !was_on => self.state = State::Ready,
            regs::CMD_STANDBY if self.state == State::Ready => self.state = State::Standby,
            regs::CMD_SLEEP if self.state == State::Ready => self.state = State::Sleep,
            regs::CMD_SABORT if was_on => {
                self.state = State::Ready;
                return Action::Stop;
            }
            regs::CMD_SABORT => {}
            regs::CMD_FLUSHRXFIFO => self.rx.clear(),
            regs::CMD_FLUSHTXFIFO => self.tx.clear(),
            _ => panic!("SPIRIT1: command {command:#04x} in {:?}", self.state),
        }
        Action::None
    }
}
