//! In place of `firmware/src/radio/spi.rs`: the same transfers, to the simulated SPIRIT1.

use embassy_stm32::Peri;
use embassy_stm32::peripherals::{PA15, PB3, PB4, PB5, SPI1};
use embassy_stm32::spi::Error as SpiError;
use tower_sim::device;

use super::regs;

pub type Status = [u8; 2];

pub struct Spirit1Spi(());

impl Spirit1Spi {
    pub fn new(
        _spi: Peri<'static, SPI1>,
        _sck: Peri<'static, PB3>,
        _mosi: Peri<'static, PB5>,
        _miso: Peri<'static, PB4>,
        _cs: Peri<'static, PA15>,
    ) -> Self {
        Self(())
    }

    /// (The status is not used: the driver reads the state register.)
    pub fn write_regs(&mut self, addr: u8, data: &[u8]) -> Result<Status, SpiError> {
        device::spi_write(&[&[regs::WRITE, addr], data].concat());
        Ok([0; 2])
    }

    pub fn read_regs(&mut self, addr: u8, out: &mut [u8]) -> Result<Status, SpiError> {
        let mut request = vec![0; 2 + out.len()];
        request[..2].copy_from_slice(&[regs::READ, addr]);
        let back = device::spi_read(&request);
        out.copy_from_slice(&back[2..]);
        Ok([back[0], back[1]])
    }

    pub fn read_reg(&mut self, addr: u8) -> Result<(u8, Status), SpiError> {
        let mut b = [0];
        let status = self.read_regs(addr, &mut b)?;
        Ok((b[0], status))
    }

    pub fn write_reg(&mut self, addr: u8, value: u8) -> Result<Status, SpiError> {
        self.write_regs(addr, &[value])
    }

    pub fn command(&mut self, command: u8) -> Result<Status, SpiError> {
        device::spi_write(&[regs::COMMAND, command]);
        Ok([0; 2])
    }

    pub fn write_fifo(&mut self, data: &[u8]) -> Result<Status, SpiError> {
        self.write_regs(regs::FIFO, data)
    }

    pub fn read_fifo(&mut self, out: &mut [u8]) -> Result<Status, SpiError> {
        self.read_regs(regs::FIFO, out)
    }
}
