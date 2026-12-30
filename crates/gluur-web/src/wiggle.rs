//! Moves the mouse a little when nobody uses it, so that the screen of the attached computer stays on, also while it waits for a login.

use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gluur_core::input::ToInput;
use gluur_core::power::Usb;
use tokio::sync::watch;

use crate::files;
use crate::import::keys_text;

/// `on`, or anything else.
const FILE: &str = "mouse-wiggle";

/// The lock screen of Windows turns the display off after a minute.
const EVERY: Duration = Duration::from_secs(30);

/// One step there and one back. The mouse that says how far it moved does it, because nobody has to know where the pointer is.
pub const STEPS: [ToInput; 2] = [step(1), step(-1)];

const fn step(dx: i8) -> ToInput {
    ToInput::Move {
        buttons: 0,
        dx,
        dy: 0,
        wheel: 0,
    }
}

/// The choice of the administrator.
pub struct Wiggle {
    file: PathBuf,
    on: watch::Sender<bool>,
}

impl Wiggle {
    /// Off, until somebody turns it on: an open session would never lock itself.
    pub fn load(folder: &Path) -> Self {
        let file = folder.join(FILE);
        let on = std::fs::read_to_string(&file).is_ok_and(|t| t.trim() == "on");
        Wiggle {
            file,
            on: watch::channel(on).0,
        }
    }

    pub fn is_on(&self) -> bool {
        *self.on.borrow()
    }

    pub fn set(&self, on: bool) -> io::Result<()> {
        files::save(&self.file, keys_text(on).as_bytes())?;
        self.on.send_replace(on);
        Ok(())
    }

    /// For the hub.
    pub fn clock(&self) -> Clock {
        Clock {
            on: self.on.subscribe(),
            last: Instant::now(),
        }
    }
}

/// When it is time.
pub struct Clock {
    on: watch::Receiver<bool>,
    /// The last time that the computer got something.
    last: Instant,
}

impl Clock {
    pub fn used(&mut self, now: Instant) {
        self.last = now;
    }

    pub fn next(&self) -> Option<Instant> {
        self.on.borrow().then(|| self.last + EVERY)
    }

    /// A computer that sleeps stays asleep. `holds`: a key or button is down, and this must not let go of it.
    pub fn is_due(&mut self, usb: Option<Usb>, holds: bool, now: Instant) -> bool {
        if self.next().is_none_or(|t| now < t) {
            return false;
        }
        self.last = now;
        !holds && !matches!(usb, Some(Usb::Asleep | Usb::Unplugged))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clock(on: bool) -> (watch::Sender<bool>, Clock, Instant) {
        let (to, on) = watch::channel(on);
        let last = Instant::now();
        (to, Clock { on, last }, last)
    }

    #[test]
    fn it_waits_until_nobody_uses_the_computer() {
        let (_to, mut c, start) = clock(true);
        let at = |s| start + Duration::from_secs(s);
        assert!(!c.is_due(Some(Usb::Ready), false, at(29)));
        c.used(at(29));
        assert!(!c.is_due(Some(Usb::Ready), false, at(58)));
        assert!(c.is_due(Some(Usb::Ready), false, at(59)));
        assert!(!c.is_due(Some(Usb::Ready), false, at(60)));
        assert!(c.is_due(None, false, at(89)), "not every board knows");
    }

    #[test]
    fn it_wakes_nothing_and_lets_go_of_nothing() {
        let (_to, mut c, start) = clock(true);
        let at = |s| start + Duration::from_secs(s);
        assert!(!c.is_due(Some(Usb::Asleep), false, at(100)));
        assert!(!c.is_due(Some(Usb::Unplugged), false, at(200)));
        assert!(!c.is_due(Some(Usb::Ready), true, at(300)));
        assert!(c.next() > Some(at(300)), "it must not try again at once");
    }

    #[test]
    fn it_is_off_until_somebody_turns_it_on() {
        let (to, mut c, start) = clock(false);
        let late = start + Duration::from_secs(100);
        assert!(c.next().is_none() && !c.is_due(Some(Usb::Ready), false, late));
        to.send_replace(true);
        assert!(c.is_due(Some(Usb::Ready), false, late));
    }
}
