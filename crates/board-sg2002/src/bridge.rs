//! The HDMI bridge: whether a computer sends a picture, and its size.
//!
//! Every access follows the list in nanokvm-go/specs/s3-bridge.md, 5.1, which is complete: nothing else may be sent to the bridge. It
//! allows access on the variant `ux` only. On all others not even a register may be read.

use std::io;

use crate::Size;

/// The bus of the bridge, already set to its address.
pub trait Bus {
    /// One transfer.
    fn write(&mut self, bytes: &[u8]) -> io::Result<()>;
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<()>;
}

/// The only register writes. The second one opens the bridge for reading, and the third one closes it.
const BANK: u8 = 0xff;
const OPEN: [u8; 2] = [0xee, 1];
const CLOSE: [u8; 2] = [0xee, 0];
const CONTROL: u8 = 0x80;
const SIZE: u8 = 0x85;
const STATUS: u8 = 0x86;

const STABLE: u8 = 0x55;
const TRIES: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Variant {
    Ux,
    /// No access is allowed.
    Other,
}

impl Variant {
    /// From the content of `/etc/kvm/hdmi_version`. Only a clear `ux` counts, also where the stock software would guess.
    pub fn parse(text: &str) -> Self {
        match text.trim() {
            "ux" => Variant::Ux,
            _ => Variant::Other,
        }
    }
}

fn select(bus: &mut dyn Bus, bank: u8) -> io::Result<()> {
    bus.write(&[BANK, bank])
}

fn register<const N: usize>(bus: &mut dyn Bus, number: u8) -> io::Result<[u8; N]> {
    let mut value = [0; N];
    bus.write(&[number])?;
    bus.read(&mut value)?;
    Ok(value)
}

fn look(bus: &mut dyn Bus) -> io::Result<Option<Size>> {
    select(bus, STATUS)?;
    if register(bus, 0xa3)? != [STABLE] {
        return Ok(None);
    }
    select(bus, SIZE)?;
    let height = u16::from_be_bytes(register(bus, 0xf0)?).into();
    let width = u16::from_be_bytes(register(bus, 0xea)?).into();
    Ok(Some(Size { width, height }))
}

/// Without waits in between, because others may use the bus too.
fn once(bus: &mut dyn Bus) -> io::Result<Option<Size>> {
    select(bus, CONTROL)?;
    let result = bus.write(&OPEN).and_then(|()| look(bus));
    // Close it whatever happened, but never write to an unknown bank.
    let mut selected = select(bus, CONTROL);
    for _ in 1..TRIES {
        if selected.is_err() {
            selected = select(bus, CONTROL);
        }
    }
    selected.map_err(|e| io::Error::new(e.kind(), format!("the bridge stays open: {e}")))?;
    bus.write(&CLOSE)?;
    result
}

/// `None`: no signal.
pub fn signal(bus: &mut dyn Bus) -> io::Result<Option<Size>> {
    let mut result = once(bus);
    for _ in 1..TRIES {
        if result.is_err() {
            result = once(bus);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A bridge that refuses everything that the spec does not list.
    struct Fake {
        bank: Option<u8>,
        open: bool,
        pointer: Option<u8>,
        status: u8,
        height: [u8; 2],
        width: [u8; 2],
        writes: Vec<Vec<u8>>,
        /// These transfers fail, counted from 0.
        broken: Vec<usize>,
        count: usize,
    }

    impl Fake {
        fn new(status: u8, width: u16, height: u16) -> Self {
            Fake {
                bank: None,
                open: false,
                pointer: None,
                status,
                height: height.to_be_bytes(),
                width: width.to_be_bytes(),
                writes: Vec::new(),
                broken: Vec::new(),
                count: 0,
            }
        }

        fn step(&mut self) -> io::Result<()> {
            self.count += 1;
            if self.broken.contains(&(self.count - 1)) {
                return Err(io::Error::other("no answer"));
            }
            Ok(())
        }
    }

    impl Bus for Fake {
        fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
            self.writes.push(bytes.into());
            let failed = self.step();
            match *bytes {
                [0xff, bank @ (0x80 | 0x85 | 0x86)] => {
                    // After a failure nobody knows which bank it is.
                    self.bank = failed.is_ok().then_some(bank);
                }
                [0xee, value @ (0 | 1)] => {
                    assert_eq!(self.bank, Some(0x80), "written to a wrong bank");
                    if failed.is_ok() {
                        self.open = value == 1;
                    }
                }
                [register] => {
                    assert!(self.open && matches!(self.bank, Some(0x85 | 0x86)));
                    self.pointer = Some(register);
                }
                _ => panic!("not allowed: {bytes:02x?}"),
            }
            failed
        }

        fn read(&mut self, bytes: &mut [u8]) -> io::Result<()> {
            let register = self.pointer.take().expect("a read follows its register");
            self.step()?;
            match (self.bank, register) {
                (Some(0x86), 0xa3) => bytes.copy_from_slice(&[self.status]),
                (Some(0x85), 0xf0) => bytes.copy_from_slice(&self.height),
                (Some(0x85), 0xea) => bytes.copy_from_slice(&self.width),
                other => panic!("nothing to read there: {other:02x?}"),
            }
            Ok(())
        }
    }

    #[test]
    fn sizes_and_missing_signals_are_seen() {
        for (width, height) in [(1920, 1080), (640, 480), (1366, 768)] {
            let mut b = Fake::new(0x55, width, height);
            let size = signal(&mut b).unwrap().unwrap();
            assert_eq!((size.width, size.height), (width.into(), height.into()));
            assert!(!b.open);
        }
        for status in [0x88, 0, 0xff] {
            let mut b = Fake::new(status, 1920, 1080);
            assert_eq!(signal(&mut b).unwrap(), None);
            assert!(!b.open && !b.writes.contains(&vec![0xff, 0x85]));
        }
    }

    #[test]
    fn one_lost_transfer_anywhere_changes_nothing() {
        let mut b = Fake::new(0x55, 1920, 1080);
        signal(&mut b).unwrap();
        for i in 0..b.count {
            let mut b = Fake::new(0x55, 1920, 1080);
            b.broken = vec![i];
            assert!(signal(&mut b).unwrap().is_some(), "transfer {i}");
            assert!(!b.open, "transfer {i}");
        }
    }

    #[test]
    fn it_is_not_closed_in_an_unknown_bank_and_recovers() {
        let mut b = Fake::new(0x55, 1920, 1080);
        // Bank, open, bank, register, status, bank, two registers with their values: then the bank for closing fails each time.
        b.broken = (10..100).collect();
        assert!(signal(&mut b).is_err());
        assert!(b.open && !b.writes.contains(&CLOSE.to_vec()));
        b.broken.clear();
        b.writes.clear();
        assert!(signal(&mut b).unwrap().is_some());
        assert_eq!(b.writes[..2], [vec![0xff, 0x80], OPEN.to_vec()]);
        assert_eq!(b.writes.last().unwrap(), &CLOSE);
        assert!(!b.open);
    }

    #[test]
    fn only_a_clear_ux_is_touched() {
        assert_eq!(Variant::parse("ux\n"), Variant::Ux);
        for other in ["", "c", "d", "ue", "u", "uxe", "UX"] {
            assert_eq!(Variant::parse(other), Variant::Other, "{other}");
        }
    }
}
