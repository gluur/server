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
            back: false,
        }
    }
}

/// When it is time.
pub struct Clock {
    on: watch::Receiver<bool>,
    /// The last time that the computer got something.
    last: Instant,
    /// The next step is to the left.
    back: bool,
}

impl Clock {
    pub fn used(&mut self, now: Instant) {
        self.last = now;
    }

    pub fn next(&self) -> Option<Instant> {
        self.on.borrow().then(|| self.last + EVERY)
    }

    /// One step to the right, and the next time one to the left. Both at once would not do: a computer that asks for the mouse only every few
    /// seconds gets the first and not the second, and the pointer would wander off. The mouse that says how far it moved does it, because
    /// nobody has to know where the pointer is.
    ///
    /// A computer that sleeps stays asleep. `holds`: a key or button is down, and this must not let go of it.
    pub fn step(&mut self, usb: Option<Usb>, holds: bool, now: Instant) -> Option<ToInput> {
        if self.next().is_none_or(|t| now < t) {
            return None;
        }
        self.last = now;
        if holds || matches!(usb, Some(Usb::Asleep | Usb::Unplugged)) {
            return None;
        }
        let dx = if self.back { -1 } else { 1 };
        self.back = !self.back;
        Some(ToInput::Move {
            buttons: 0,
            dx,
            dy: 0,
            wheel: 0,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const READY: Option<Usb> = Some(Usb::Ready);

    fn clock(on: bool) -> (watch::Sender<bool>, Clock, Instant) {
        let (to, on) = watch::channel(on);
        let last = Instant::now();
        let back = false;
        (to, Clock { on, last, back }, last)
    }

    /// How far it moves then.
    fn moved(c: &mut Clock, usb: Option<Usb>, holds: bool, now: Instant) -> i8 {
        match c.step(usb, holds, now) {
            Some(ToInput::Move { dx, .. }) => dx,
            None => 0,
            m => panic!("{m:?}"),
        }
    }

    #[test]
    fn it_waits_until_nobody_uses_the_computer() {
        let (_to, mut c, start) = clock(true);
        let at = |s| start + Duration::from_secs(s);
        assert_eq!(moved(&mut c, READY, false, at(29)), 0);
        c.used(at(29));
        assert_eq!(moved(&mut c, READY, false, at(58)), 0);
        assert_eq!(moved(&mut c, READY, false, at(59)), 1);
        assert_eq!(moved(&mut c, READY, false, at(60)), 0);
        // Not every board knows whether the computer is there.
        assert_eq!(moved(&mut c, None, false, at(89)), -1);
        assert_eq!(moved(&mut c, READY, false, at(119)), 1);
    }

    #[test]
    fn it_wakes_nothing_and_lets_go_of_nothing() {
        let (_to, mut c, start) = clock(true);
        let at = |s| start + Duration::from_secs(s);
        assert_eq!(moved(&mut c, Some(Usb::Asleep), false, at(100)), 0);
        assert_eq!(moved(&mut c, Some(Usb::Unplugged), false, at(200)), 0);
        assert_eq!(moved(&mut c, Some(Usb::Ready), true, at(300)), 0);
        assert!(c.next() > Some(at(300)), "it must not try again at once");
    }

    #[test]
    fn it_is_off_until_somebody_turns_it_on() {
        let (to, mut c, start) = clock(false);
        let late = start + Duration::from_secs(100);
        assert!(c.next().is_none());
        assert_eq!(moved(&mut c, READY, false, late), 0);
        to.send_replace(true);
        assert_eq!(moved(&mut c, READY, false, late), 1);
    }
}
