//! A button on the device itself, that wakes its tiny screen: a key that the kernel knows, or a line of a GPIO chip.

use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::str::FromStr;

use gluur_core::board::DeviceButton;

use crate::chip::Line;
use crate::{Header, Pin, take};

/// Where the button is: `17:low` for a GPIO line, or `gpio-keys:431` for a key by the name of its input device and its code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ButtonAt {
    Pin(Pin),
    Key { device: String, code: u16 },
}

impl FromStr for ButtonAt {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, ()> {
        if let Ok(pin) = s.parse() {
            return Ok(ButtonAt::Pin(pin));
        }
        let (device, code) = s.rsplit_once(':').ok_or(())?;
        if device.is_empty() || !code.bytes().all(|b| b.is_ascii_digit()) {
            return Err(());
        }
        Ok(ButtonAt::Key {
            device: device.into(),
            code: code.parse().map_err(|_| ())?,
        })
    }
}

impl ButtonAt {
    /// `chip` is another label than those of the header, for tests.
    pub fn open(&self, header: &Header, chip: Option<&str>) -> io::Result<Box<dyn DeviceButton>> {
        Ok(match self {
            ButtonAt::Pin(pin) => {
                let n = pin.number;
                if !header.pins.contains(&n) {
                    let text =
                        format!("GPIO {n} for the button of the screen is not on the header");
                    return Err(io::Error::other(text));
                }
                let line = Line {
                    number: n,
                    low: pin.low,
                    output: false,
                    edges: true,
                };
                let lines = take(header, chip, &[("the button of the screen", line)])?;
                Box::new(Button::new(lines.into_events()?, 48, edge))
            }
            ButtonAt::Key { device, code } => open_key(device, *code)?,
        })
    }
}

/// Of a key of the kernel, without a header.
pub fn open_key(device: &str, code: u16) -> io::Result<Box<dyn DeviceButton>> {
    let path = find(Path::new("/sys/class/input"), device)?;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(Path::new("/dev/input").join(path))?;
    Ok(Box::new(Button::new(file, EVENT, move |e| key(e, code))))
}

/// The number of an input device changes, and its name does not.
fn find(folder: &Path, name: &str) -> io::Result<String> {
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        let file = entry.file_name();
        let Some(event) = file.to_str().filter(|n| n.starts_with("event")) else {
            continue;
        };
        let found = std::fs::read_to_string(entry.path().join("device/name"));
        if found.is_ok_and(|n| n.trim_end() == name) {
            return Ok(event.into());
        }
    }
    let text = format!("there is no input device with the name {name}");
    Err(io::Error::new(io::ErrorKind::NotFound, text))
}

/// The time in `struct input_event`: two numbers as long as an address.
const TIME: usize = 2 * size_of::<usize>();
pub(crate) const EVENT: usize = TIME + 8;

/// After the time, `struct input_event` has the type, the code and the value.
pub(crate) fn parts(e: &[u8]) -> (u16, u16, i32) {
    let e = &e[TIME..];
    (
        u16::from_ne_bytes([e[0], e[1]]),
        u16::from_ne_bytes([e[2], e[3]]),
        i32::from_ne_bytes([e[4], e[5], e[6], e[7]]),
    )
}

/// 2 as a value is a repeat.
fn key(e: &[u8], wanted: u16) -> Option<bool> {
    const EV_KEY: u16 = 1;
    let (kind, code, value) = parts(e);
    (kind == EV_KEY && code == wanted && value != 2).then_some(value == 1)
}

/// `struct gpio_v2_line_event`: after the time, 1 for "becomes active" and 2 for the end of that.
fn edge(e: &[u8]) -> Option<bool> {
    match u32::from_ne_bytes([e[8], e[9], e[10], e[11]]) {
        1 => Some(true),
        2 => Some(false),
        _ => None,
    }
}

struct Button<F> {
    file: File,
    size: usize,
    read: F,
}

impl<F: Fn(&[u8]) -> Option<bool>> Button<F> {
    /// The kernel gives only whole events of this size.
    fn new(file: File, size: usize, read: F) -> Self {
        Button { file, size, read }
    }
}

impl<F: Fn(&[u8]) -> Option<bool>> DeviceButton for Button<F> {
    fn fd(&self) -> BorrowedFd<'_> {
        self.file.as_fd()
    }

    fn next(&mut self) -> io::Result<Option<bool>> {
        let mut event = [0; 48];
        loop {
            match self.file.read(&mut event[..self.size]) {
                Ok(n) if n == self.size => {
                    if let Some(down) = (self.read)(&event[..n]) {
                        return Ok(Some(down));
                    }
                }
                Ok(_) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(None),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_button_is_a_pin_or_a_key() {
        let pin = |number, low| Ok(ButtonAt::Pin(Pin { number, low }));
        assert_eq!("17:low".parse(), pin(17, true));
        assert_eq!("17".parse(), pin(17, false));
        let key = ButtonAt::Key {
            device: "a: b".into(),
            code: 431,
        };
        assert_eq!("a: b:431".parse(), Ok(key));
        for bad in ["", ":", "x", "x:", ":4", "x:-1", "x:99999", "x:+4"] {
            assert!(bad.parse::<ButtonAt>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn events_are_read() {
        let event = |kind: u16, code: u16, value: i32| {
            let mut e = vec![7; TIME];
            e.extend(kind.to_ne_bytes());
            e.extend(code.to_ne_bytes());
            e.extend(value.to_ne_bytes());
            e
        };
        assert_eq!(key(&event(1, 431, 1), 431), Some(true));
        assert_eq!(key(&event(1, 431, 0), 431), Some(false));
        for other in [
            event(1, 431, 2),
            event(1, 430, 1),
            event(0, 0, 0),
            event(4, 431, 1),
        ] {
            assert_eq!(key(&other, 431), None);
        }
        let mut e = [0; 48];
        e[..8].fill(9);
        for (id, is) in [(1u32, Some(true)), (2, Some(false)), (3, None)] {
            e[8..12].copy_from_slice(&id.to_ne_bytes());
            assert_eq!(edge(&e), is);
        }
    }

    #[test]
    fn a_device_is_found_by_its_name() {
        let folder = std::env::temp_dir().join(format!("gluur-key-{}", std::process::id()));
        for (event, name) in [
            ("event0", "other\n"),
            ("event7", "gpio-keys\n"),
            ("input3", "gpio-keys\n"),
        ] {
            let d = folder.join(event).join("device");
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("name"), name).unwrap();
        }
        assert_eq!(find(&folder, "gpio-keys").unwrap(), "event7");
        assert!(find(&folder, "gpio").is_err());
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
