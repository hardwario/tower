//! An in-memory serial port for tests: what the device sends is there to read, what is written is kept.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serialport::{ClearBuffer, DataBits, FlowControl, Parity, SerialPort, StopBits};

/// A drained one answers a read as a serial port does past its read timeout (`TimedOut`), so the
/// code under test runs its real timeout paths.
#[derive(Default)]
pub struct MockPort {
    to_read: Mutex<VecDeque<u8>>,
    /// Everything written (host to device).
    written: Arc<Mutex<Vec<u8>>>,
    /// Cap each read to this many bytes (a UART delivers them in reads of any size); 0 = no cap.
    read_chunk: usize,
    /// What the next read fails with.
    fault: Option<io::ErrorKind>,
    /// The modem lines driven, in order: `('R' | 'D', level)`.
    lines: Arc<Mutex<Vec<(char, bool)>>>,
}

impl MockPort {
    pub fn new(to_read: impl AsRef<[u8]>) -> Self {
        let port = Self::default();
        port.feed(to_read);
        port
    }

    /// Hands out at most `n` bytes a read.
    pub fn in_chunks(mut self, n: usize) -> Self {
        self.read_chunk = n;
        self
    }

    /// The next read fails with `kind`.
    pub fn failing(mut self, kind: io::ErrorKind) -> Self {
        self.fault = Some(kind);
        self
    }

    /// More for the host to read.
    pub fn feed(&self, bytes: impl AsRef<[u8]>) {
        self.queue().extend(bytes.as_ref());
    }

    /// Nothing is left to read.
    pub fn drained(&self) -> bool {
        self.queue().is_empty()
    }

    /// A view of everything written (host to device), which outlives the port's move too.
    pub fn written(&self) -> Arc<Mutex<Vec<u8>>> {
        self.written.clone()
    }

    /// A view of the modem lines driven, which outlives the port's move into the code under test.
    pub fn lines(&self) -> Arc<Mutex<Vec<(char, bool)>>> {
        self.lines.clone()
    }

    fn queue(&self) -> std::sync::MutexGuard<'_, VecDeque<u8>> {
        self.to_read.lock().unwrap()
    }
}

impl Read for MockPort {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if let Some(kind) = self.fault.take() {
            return Err(kind.into());
        }
        let chunk = match self.read_chunk {
            0 => buf.len(),
            n => n.min(buf.len()),
        };
        let mut queue = self.queue();
        if queue.is_empty() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let n = chunk.min(queue.len());
        for slot in &mut buf[..n] {
            *slot = queue.pop_front().unwrap();
        }
        Ok(n)
    }
}

impl Write for MockPort {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.written.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// What a port has beyond its bytes: the modem lines are recorded, the input can be cleared, the rest
/// is accepted and ignored.
impl SerialPort for MockPort {
    fn name(&self) -> Option<String> {
        None
    }
    fn baud_rate(&self) -> serialport::Result<u32> {
        Ok(crate::port::CONSOLE_BAUD)
    }
    fn data_bits(&self) -> serialport::Result<DataBits> {
        Ok(DataBits::Eight)
    }
    fn flow_control(&self) -> serialport::Result<FlowControl> {
        Ok(FlowControl::None)
    }
    fn parity(&self) -> serialport::Result<Parity> {
        Ok(Parity::None)
    }
    fn stop_bits(&self) -> serialport::Result<StopBits> {
        Ok(StopBits::One)
    }
    fn timeout(&self) -> Duration {
        Duration::ZERO
    }
    fn set_baud_rate(&mut self, _: u32) -> serialport::Result<()> {
        Ok(())
    }
    fn set_data_bits(&mut self, _: DataBits) -> serialport::Result<()> {
        Ok(())
    }
    fn set_flow_control(&mut self, _: FlowControl) -> serialport::Result<()> {
        Ok(())
    }
    fn set_parity(&mut self, _: Parity) -> serialport::Result<()> {
        Ok(())
    }
    fn set_stop_bits(&mut self, _: StopBits) -> serialport::Result<()> {
        Ok(())
    }
    fn set_timeout(&mut self, _: Duration) -> serialport::Result<()> {
        Ok(())
    }
    fn write_request_to_send(&mut self, level: bool) -> serialport::Result<()> {
        self.lines.lock().unwrap().push(('R', level));
        Ok(())
    }
    fn write_data_terminal_ready(&mut self, level: bool) -> serialport::Result<()> {
        self.lines.lock().unwrap().push(('D', level));
        Ok(())
    }
    fn read_clear_to_send(&mut self) -> serialport::Result<bool> {
        Ok(false)
    }
    fn read_data_set_ready(&mut self) -> serialport::Result<bool> {
        Ok(false)
    }
    fn read_ring_indicator(&mut self) -> serialport::Result<bool> {
        Ok(false)
    }
    fn read_carrier_detect(&mut self) -> serialport::Result<bool> {
        Ok(false)
    }
    fn bytes_to_read(&self) -> serialport::Result<u32> {
        Ok(self.queue().len() as u32)
    }
    fn bytes_to_write(&self) -> serialport::Result<u32> {
        Ok(0)
    }
    fn clear(&self, buffer: ClearBuffer) -> serialport::Result<()> {
        if buffer != ClearBuffer::Output {
            self.queue().clear();
        }
        Ok(())
    }
    fn try_clone(&self) -> serialport::Result<Box<dyn SerialPort>> {
        Err(serialport::Error::new(
            serialport::ErrorKind::Unknown,
            "a mock port is not cloned",
        ))
    }
    fn set_break(&self) -> serialport::Result<()> {
        Ok(())
    }
    fn clear_break(&self) -> serialport::Result<()> {
        Ok(())
    }
}
