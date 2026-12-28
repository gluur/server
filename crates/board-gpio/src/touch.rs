//! A touch screen that the kernel knows.

use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use gluur_core::board::{Touch, TouchPanel};

use crate::key::{EVENT, parts};

// Of `linux/input-event-codes.h`.
const EV_SYN: u16 = 0;
const EV_KEY: u16 = 1;
const EV_ABS: u16 = 3;
const SYN_REPORT: u16 = 0;
const SYN_DROPPED: u16 = 3;
const ABS_X: u16 = 0;
const ABS_Y: u16 = 1;
const BTN_TOUCH: u16 = 330;

/// Opens the first input device that is a touch screen. Its name depends on the chip, so it is no help.
pub fn open_touch() -> io::Result<Box<dyn TouchPanel>> {
    let name = find(Path::new("/sys/class/input"))?;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(Path::new("/dev/input").join(name))?;
    Ok(Box::new(Panel {
        file,
        state: State::default(),
    }))
}

fn find(folder: &Path) -> io::Result<String> {
    let mut all: Vec<String> = std::fs::read_dir(folder)?
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| n.starts_with("event"))
        .collect();
    all.sort();
    let is = |name: &String| {
        let can = |what: &str, code: u16| {
            let file = folder.join(name).join("device/capabilities").join(what);
            std::fs::read_to_string(file).is_ok_and(|t| has(&t, code))
        };
        can("key", BTN_TOUCH) && can("abs", ABS_X) && can("abs", ABS_Y)
    };
    all.into_iter()
        .find(is)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "there is no touch screen"))
}

/// The kernel writes such a set in hexadecimal words as long as an address, the highest first.
fn has(words: &str, code: u16) -> bool {
    let (word, bit) = (usize::from(code) / BITS, usize::from(code) % BITS);
    let word = words.split_ascii_whitespace().rev().nth(word);
    word.and_then(|w| usize::from_str_radix(w, 16).ok())
        .is_some_and(|w| w >> bit & 1 == 1)
}

const BITS: usize = usize::BITS as usize;

/// The kernel says only what changes, so remember the rest.
#[derive(Debug, Default)]
struct State {
    down: bool,
    x: i32,
    y: i32,
    /// Something is missing, up to the next complete report.
    lost: bool,
}

impl State {
    fn take(&mut self, (kind, code, value): (u16, u16, i32)) -> Option<Touch> {
        match (kind, code) {
            (EV_SYN, SYN_DROPPED) => self.lost = true,
            (EV_SYN, SYN_REPORT) if self.lost => {
                *self = State::default();
                return Some(Touch::Lost);
            }
            _ if self.lost => {}
            (EV_ABS, ABS_X) => self.x = value,
            (EV_ABS, ABS_Y) => self.y = value,
            (EV_KEY, BTN_TOUCH) => {
                let was = std::mem::replace(&mut self.down, value != 0);
                if was && value == 0 {
                    return Some(Touch::Up);
                }
            }
            (EV_SYN, SYN_REPORT) if self.down => return Some(Touch::At(self.x, self.y)),
            _ => {}
        }
        None
    }
}

struct Panel {
    file: File,
    state: State,
}

impl TouchPanel for Panel {
    fn fd(&self) -> BorrowedFd<'_> {
        self.file.as_fd()
    }

    fn next(&mut self) -> io::Result<Option<Touch>> {
        let mut event = [0; EVENT];
        loop {
            match self.file.read(&mut event) {
                Ok(EVENT) => {
                    if let Some(t) = self.state.take(parts(&event)) {
                        return Ok(Some(t));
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
    fn a_finger_is_followed() {
        let mut s = State::default();
        let mut all = Vec::new();
        for e in [
            (EV_ABS, ABS_X, 7),
            (EV_ABS, ABS_Y, 9),
            (EV_KEY, BTN_TOUCH, 1),
            (EV_SYN, SYN_REPORT, 0),
            // Only one of the two changes.
            (EV_ABS, ABS_X, 8),
            (EV_SYN, SYN_REPORT, 0),
            // Some drivers say this each time.
            (EV_KEY, BTN_TOUCH, 1),
            (EV_KEY, 172, 1),
            (EV_SYN, SYN_REPORT, 0),
            (EV_KEY, BTN_TOUCH, 0),
            (EV_SYN, SYN_REPORT, 0),
            (EV_KEY, BTN_TOUCH, 0),
            (EV_SYN, SYN_REPORT, 0),
            (EV_KEY, BTN_TOUCH, 1),
            (EV_SYN, SYN_DROPPED, 0),
            (EV_KEY, BTN_TOUCH, 0),
            (EV_SYN, SYN_REPORT, 0),
        ] {
            all.extend(s.take(e));
        }
        use Touch::{At, Lost, Up};
        assert_eq!(all, [At(7, 9), At(8, 9), At(8, 9), Up, Lost]);
    }

    #[test]
    fn a_touch_screen_is_found_by_what_it_can_do() {
        let folder = std::env::temp_dir().join(format!("gluur-touch-{}", std::process::id()));
        let word = usize::from(BTN_TOUCH) / BITS;
        let key = format!(
            "{:x}{}",
            1usize << (usize::from(BTN_TOUCH) % BITS),
            " 0".repeat(word)
        );
        for (name, key, abs) in [
            ("event0", "4000 0", "0"),
            ("event1", &*key, "3"),
            ("event2", &*key, "0"),
        ] {
            let d = folder.join(name).join("device/capabilities");
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("key"), format!("{key}\n")).unwrap();
            std::fs::write(d.join("abs"), format!("{abs}\n")).unwrap();
        }
        assert_eq!(find(&folder).unwrap(), "event1");
        std::fs::remove_dir_all(folder.join("event1")).unwrap();
        assert!(find(&folder).is_err());
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
