//! The 1-Wire drivers on a simulated bus, bit by bit: several devices on one line, DS18B20 thermometers and
//! Soil Sensors (a DS28E17 with its two I²C parts), and what goes wrong on a cable.

use tower_modules::Invalid;
use tower_modules::onewire::{Error, Rom, Search, Wire, crc8, crc16};
use tower_modules::{ds18b20, ds28e17, soil};

/// What a device on the bus is at.
enum State {
    /// It waits for a reset: another device was addressed, or it has done what it was asked to.
    Out,
    /// The bits of the command that follows a reset, for every device.
    Command(Vec<bool>),
    /// In a search: the place, and how much of it is through (its bit, the complement, the master's choice).
    Search(usize, u8),
    /// Being addressed: the place.
    Match(usize),
    /// Addressed: the bytes written to it.
    Write(Vec<bool>),
    /// What it sends.
    Send(Vec<bool>),
}

enum Part {
    Thermometer {
        /// The temperature at the sensor, and the register with the last one converted.
        sixteenths: i16,
        register: [u8; 2],
        config: u8,
        converted: bool,
    },
    Soil {
        asleep: bool,
        /// The bridge has its two parts behind it.
        whole: bool,
        temperature: [u8; 2],
        moisture: u16,
        config: u8,
        /// The moisture is a new one.
        fresh: bool,
        /// Both parts take a while: a measurement is under way.
        measuring: bool,
    },
}

struct Device {
    rom: Rom,
    part: Part,
    state: State,
}

fn bits(bytes: &[u8]) -> Vec<bool> {
    bytes
        .iter()
        .flat_map(|b| (0..8).map(move |i| b >> i & 1 != 0))
        .collect()
}

fn bytes(bits: &[bool]) -> Vec<u8> {
    (bits.as_chunks::<8>().0.iter())
        .map(|c| (0..8).fold(0, |b, i| b | u8::from(c[i]) << i))
        .collect()
}

impl Device {
    fn rom_bit(&self, place: usize) -> bool {
        self.rom.0[place / 8] >> (place % 8) & 1 != 0
    }

    fn reset(&mut self) -> bool {
        self.state = State::Out;
        if let Part::Soil { asleep, .. } = &mut self.part
            && std::mem::replace(asleep, false)
        {
            return false; // it wakes up with this one
        }
        self.state = State::Command(vec![]);
        true
    }

    fn hear(&mut self, bit: bool) {
        self.state = match std::mem::replace(&mut self.state, State::Out) {
            State::Command(mut command) => {
                command.push(bit);
                match bytes(&command).as_slice() {
                    [] => State::Command(command),
                    [0x55] => State::Match(0),
                    [0xCC] => State::Write(vec![]),
                    [0xF0] => State::Search(0, 0),
                    other => panic!("no ROM command: {other:02x?}"),
                }
            }
            State::Match(place) if self.rom_bit(place) != bit => State::Out,
            State::Match(63) => State::Write(vec![]),
            State::Match(place) => State::Match(place + 1),
            State::Search(place, 2) if self.rom_bit(place) != bit || place == 63 => State::Out,
            State::Search(place, 2) => State::Search(place + 1, 0),
            State::Search(..) => panic!("a write where the search reads"),
            State::Write(mut written) => {
                written.push(bit);
                if written.len() % 8 != 0 {
                    State::Write(written)
                } else {
                    match self.part.does(&bytes(&written)) {
                        Some(answer) => State::Send(bits(&answer)),
                        None => State::Write(written),
                    }
                }
            }
            state => state,
        };
    }

    /// The bit it puts on the line; 1 leaves the line alone.
    fn say(&mut self) -> bool {
        match &mut self.state {
            State::Search(place, step) if *step < 2 => {
                let (place, complement) = (*place, *step == 1);
                *step += 1;
                self.rom_bit(place) != complement
            }
            State::Send(bits) if !bits.is_empty() => bits.remove(0),
            _ => true,
        }
    }
}

impl Part {
    /// What it answers to `written`, once that is a whole command.
    fn does(&mut self, written: &[u8]) -> Option<Vec<u8>> {
        match self {
            Part::Thermometer {
                sixteenths,
                register,
                config,
                converted,
            } => match written {
                [0x44] => {
                    (*register, *converted) = (sixteenths.to_le_bytes(), true);
                    Some(vec![])
                }
                [0x4E, _, _, resolution] => {
                    *config = *resolution;
                    Some(vec![])
                }
                [0xBE] => {
                    let byte6 = if *converted { 0x10 } else { 0x0C };
                    let mut s = vec![register[0], register[1], 0x4B, 0x46, *config, 0xFF, byte6, 0x10];
                    s.push(crc8(&s));
                    Some(s)
                }
                _ => None,
            },
            Part::Soil {
                asleep,
                whole,
                temperature,
                moisture,
                config,
                fresh,
                measuring,
            } => {
                if written == [0x1E] {
                    *asleep = true;
                    return Some(vec![]);
                }
                let (length, answers) = match written {
                    [0x4B, _, n, ..] => (3 + usize::from(*n), 2),
                    [0x87, ..] => (3, 1),
                    [0x2D, _, n, ..] => (3 + usize::from(*n) + 1, 2),
                    _ => return None,
                };
                if written.len() != length + 2 {
                    return None;
                }
                let (packet, crc) = written.split_at(length);
                // Busy for a few slots (a byte of ones, then a zero and the status after it; the bits are
                // put in front below).
                let ok = !crc16(0, packet) == u16::from_le_bytes([crc[0], crc[1]]);
                let mut status = vec![0u8; answers];
                let mut data = vec![];
                if !ok {
                    status[0] = 0x01;
                } else if !*whole {
                    status[0] = 0x02;
                } else {
                    match packet {
                        [0x4B, 0x90, 2, 0x01, value] | [0x4B, 0x90, 3, 0x01, value, _] => {
                            *config = *value & 0x7F;
                            *measuring |= value & 0x80 != 0;
                        }
                        [0x4B, 0x50, 1, _] => (*measuring, *fresh) = (true, false),
                        [0x2D, 0x90, 1, 0x01, 1] => data.push(*config),
                        [0x2D, 0x90, 1, 0x00, 2] => data.extend(*temperature),
                        [0x87, 0x51, 2] => {
                            let stale = if std::mem::replace(fresh, false) {
                                0
                            } else {
                                0x4000
                            };
                            data.extend((*moisture | stale).to_be_bytes());
                        }
                        // (A damaged packet does not come this far.)
                        other => panic!("nothing like that: {other:02x?}"),
                    }
                }
                Some([&[BUSY], status.as_slice(), &data].concat())
            }
        }
    }

    /// Time enough for a measurement.
    fn wait(&mut self) {
        if let Part::Soil {
            config,
            fresh,
            measuring,
            ..
        } = self
            && std::mem::replace(measuring, false)
        {
            *config |= 0x80;
            *fresh = true;
        }
    }
}

/// The bridge's answer starts with seven slots of ones and a zero: busy, then done.
const BUSY: u8 = 0b0111_1111;

#[derive(Default)]
struct Bus {
    devices: Vec<Device>,
    /// The line has no pull-up, or is shorted.
    dead: bool,
    /// The slot, counted from now, that a disturbance turns round.
    disturbed: Option<usize>,
}

impl Bus {
    fn with(devices: impl IntoIterator<Item = Device>) -> Self {
        Self {
            devices: devices.into_iter().collect(),
            ..Self::default()
        }
    }

    fn wait(&mut self) {
        self.devices.iter_mut().for_each(|d| d.part.wait());
    }

    /// Whether every Soil Sensor's bridge sleeps.
    fn asleep(&self) -> bool {
        self.devices
            .iter()
            .all(|d| !matches!(d.part, Part::Soil { asleep: false, .. }))
    }

    /// The bus as the search finds it.
    fn search(&mut self) -> Result<Vec<Rom>, Error> {
        let mut search = Search::new();
        std::iter::from_fn(|| search.next(self).transpose()).collect()
    }
}

impl Wire for Bus {
    fn reset(&mut self) -> bool {
        let there = self
            .devices
            .iter_mut()
            .map(Device::reset)
            .filter(|there| *there)
            .count();
        !self.dead && there > 0
    }

    fn write_bit(&mut self, bit: bool) {
        self.devices.iter_mut().for_each(|d| d.hear(bit));
    }

    fn read_bit(&mut self) -> bool {
        let line = self.devices.iter_mut().fold(!self.dead, |line, d| line & d.say());
        match &mut self.disturbed {
            Some(0) => {
                self.disturbed = None;
                !line
            }
            Some(slots) => {
                *slots -= 1;
                line
            }
            None => line,
        }
    }
}

fn rom(family: u8, number: u64) -> Rom {
    let n = number.to_le_bytes();
    let mut rom = [family, n[0], n[1], n[2], n[3], n[4], n[5], 0];
    rom[7] = crc8(&rom[..7]);
    Rom(rom)
}

fn thermometer(number: u64, sixteenths: i16) -> Device {
    Device {
        rom: rom(ds18b20::FAMILY, number),
        part: Part::Thermometer {
            sixteenths,
            register: [0x50, 0x05],
            config: 0x1F,
            converted: false,
        },
        state: State::Out,
    }
}

fn soil_sensor(number: u64, temperature: [u8; 2], moisture: u16) -> Device {
    Device {
        rom: rom(soil::FAMILY, number),
        part: Part::Soil {
            asleep: false,
            whole: true,
            temperature,
            moisture,
            config: 0x60,
            fresh: false,
            measuring: false,
        },
        state: State::Out,
    }
}

#[test]
fn the_search_finds_every_device_once_in_one_order() {
    assert_eq!(Bus::default().search(), Ok(vec![]));
    // Numbers that differ early, late and in one bit only, the families mixed.
    let numbers = [
        0x0316_8C1E_64FF,
        0x0316_8C1E_64FE,
        0x8316_8C1E_64FF,
        0,
        0xFFFF_FFFF_FFFF,
        1,
        2,
        0x5555_5555_5555,
    ];
    for n in 1..=numbers.len() {
        let device = |i: usize| match i % 3 {
            1 => soil_sensor(numbers[i], [0, 0], 0),
            _ => thermometer(numbers[i], 0),
        };
        let found = Bus::with((0..n).map(device)).search().unwrap();
        let mut sorted: Vec<[u8; 8]> = found.iter().map(|r| r.0).collect();
        sorted.sort_unstable();
        let mut there: Vec<[u8; 8]> = (0..n).map(|i| device(i).rom.0).collect();
        there.sort_unstable();
        assert_eq!(sorted, there, "{n} devices");
        // However they are wired.
        assert_eq!(Bus::with((0..n).rev().map(device)).search().unwrap(), found);
    }
}

#[test]
fn the_search_does_not_invent_devices() {
    // Held low; a reset finds the line low already, so a driver says that nobody is there. If it did not:
    let mut shorted = Bus::with([thermometer(1, 0)]);
    shorted.dead = true;
    assert_eq!(shorted.search(), Ok(vec![]));
    struct Low;
    impl Wire for Low {
        fn reset(&mut self) -> bool {
            true
        }
        fn write_bit(&mut self, _bit: bool) {}
        fn read_bit(&mut self) -> bool {
            false
        }
    }
    assert_eq!(
        Search::new().next(&mut Low),
        Err(Error::Data(Invalid::Unexpected))
    );
    // Any one bit read wrong is an error, or changes nothing (a place where devices differ may read as if
    // they did not: then one is missing, but none is there that is not).
    let there = [thermometer(0x1234, 0).rom, thermometer(0x9876, 0).rom];
    for slot in 0..2 * 128 {
        let mut bus = Bus::with([thermometer(0x1234, 0), thermometer(0x9876, 0)]);
        bus.disturbed = Some(slot);
        if let Ok(found) = bus.search() {
            assert!(found.iter().all(|r| there.contains(r)), "slot {slot}: {found:x?}");
        }
    }
}

#[test]
fn thermometers_are_read_one_by_one() {
    let mut bus = Bus::with([
        thermometer(1, 0x0191),
        soil_sensor(5, [0x19, 0x00], 9000),
        thermometer(2, -162),
    ]);
    let found: Vec<Rom> = (bus.search().unwrap().into_iter())
        .filter(|r| r.family() == ds18b20::FAMILY)
        .collect();
    assert_eq!(found.len(), 2);
    for rom in &found {
        ds18b20::set_up(&mut bus, rom).unwrap();
        // Before the first conversion there is nothing to read.
        assert_eq!(
            ds18b20::read(&mut bus, rom),
            Err(Error::Data(Invalid::Unexpected))
        );
    }
    found
        .iter()
        .for_each(|rom| ds18b20::start(&mut bus, rom).unwrap());
    let read = |bus: &mut Bus, number| ds18b20::read(bus, &rom(ds18b20::FAMILY, number));
    assert_eq!(read(&mut bus, 1), Ok(2506));
    assert_eq!(read(&mut bus, 2), Ok(-1012));
    // One that is not there, while others are.
    assert_eq!(read(&mut bus, 3), Err(Error::Data(Invalid::Crc)));
    for device in &bus.devices {
        if let Part::Thermometer { config, .. } = device.part {
            assert_eq!(config, 0x7F, "12 bits");
        }
    }
    bus.devices.clear();
    assert_eq!(read(&mut bus, 1), Err(Error::Absent));
}

#[test]
fn the_soil_sensor_measures() {
    let mut bus = Bus::with([
        thermometer(1, 0x0191),
        soil_sensor(5, [0x19, 0x00], 9000),
        soil_sensor(6, [0xE7, 0x00], 12_000),
    ]);
    let (first, second) = (rom(soil::FAMILY, 5), rom(soil::FAMILY, 6));
    // Three rounds: the bridges sleep in between and are woken up.
    for _ in 0..3 {
        for rom in [&first, &second] {
            soil::set_up(&mut bus, rom).unwrap();
            soil::start(&mut bus, rom).unwrap();
        }
        ds28e17::sleep(&mut bus);
        assert!(bus.asleep());
        // Too early: the thermometer is not done.
        assert_eq!(
            soil::finish(&mut bus, &first),
            Err(Error::Data(Invalid::Unexpected))
        );
        for rom in [&first, &second] {
            soil::start(&mut bus, rom).unwrap();
        }
        bus.wait();
        let of = |temperature, moisture| {
            Ok(soil::Reading {
                temperature,
                moisture,
            })
        };
        assert_eq!(soil::finish(&mut bus, &first), of(2500, 9000));
        assert_eq!(soil::finish(&mut bus, &second), of(-2500, 12_000));
        // The same value again is not a new one.
        assert_eq!(
            soil::finish(&mut bus, &first),
            Err(Error::Data(Invalid::Unexpected))
        );
        ds28e17::sleep(&mut bus);
        // Whoever uses the bus wakes them.
        ds18b20::start(&mut bus, &rom(ds18b20::FAMILY, 1)).unwrap();
        assert!(!bus.asleep());
        ds28e17::sleep(&mut bus);
        assert!(bus.asleep());
    }
}

#[test]
fn a_soil_sensor_that_fails() {
    let (mut broken, one) = (soil_sensor(5, [0x19, 0x00], 9000), rom(soil::FAMILY, 5));
    if let Part::Soil { whole, .. } = &mut broken.part {
        *whole = false;
    }
    let mut bus = Bus::with([broken, thermometer(1, 0)]);
    assert_eq!(soil::set_up(&mut bus, &one), Err(Error::Refused));
    assert_eq!(soil::start(&mut bus, &one), Err(Error::Refused));
    assert_eq!(soil::finish(&mut bus, &one), Err(Error::Refused));
    // Unplugged, with another device on the bus: nobody says that the transfer is done.
    bus.devices.remove(0);
    assert_eq!(soil::start(&mut bus, &one), Err(Error::Busy));
    bus.devices.clear();
    assert_eq!(soil::start(&mut bus, &one), Err(Error::Absent));
}

/// The bridge has no CRC for what it reads: with any one slot of a measurement read wrong there is no value
/// or the right one, never a wrong one.
#[test]
fn a_disturbed_soil_sensor_gives_no_wrong_value() {
    let one = rom(soil::FAMILY, 5);
    let right = soil::Reading {
        temperature: 2500,
        moisture: 9000,
    };
    let (mut slot, mut wrong) = (0, 0);
    loop {
        let mut bus = Bus::with([soil_sensor(5, [0x19, 0x00], 9000)]);
        soil::start(&mut bus, &one).unwrap();
        bus.wait();
        bus.disturbed = Some(slot);
        match soil::finish(&mut bus, &one) {
            // The disturbance came after the last slot.
            Ok(reading) if bus.disturbed.is_some() => break assert_eq!(reading, right),
            Ok(reading) => assert_eq!(reading, right, "slot {slot}"),
            Err(_) => wrong += 1,
        }
        slot += 1;
    }
    assert!(slot > 150 && wrong > slot / 2, "{wrong} of {slot}");
}
