use std::time::{Duration, Instant};

use gluur_core::screen::{Dark, Place, Seen, Setup};
use gluur_core::video::Signal;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    /// Alone, as long as there is no user.
    Setup,
    Address,
    Status,
    Eyes,
    InUse,
}

pub const MINUTE: Duration = Duration::from_secs(60);

/// These displays burn in, so the picture moves a little each time this is over.
pub(crate) const MOVES: Duration = Duration::from_secs(120);

/// Decides what the screen shows and whether it is on. It uses a clock that never jumps.
#[derive(Debug, Clone)]
pub struct Keeper {
    pub(crate) place: Option<Place>,
    /// The port, if a browser needs to know it.
    pub(crate) port: Option<u16>,
    /// `None` before the web role has said something. What it said last stays when it is gone.
    pub(crate) seen: Option<Seen>,
    pub(crate) control: Option<Instant>,
    page: Page,
    /// The start. The picture moves with the time since then, so that it is at another place after each press too.
    began: Instant,
    on: bool,
    /// The time runs from here.
    since: Instant,
    dark: Dark,
    minute: Duration,
}

impl Keeper {
    /// It begins with a lit screen. `port` is the one for a browser.
    pub fn new(port: u16, now: Instant) -> Self {
        Keeper {
            place: None,
            port: Some(port).filter(|p| ![0, 443].contains(p)),
            seen: None,
            control: None,
            page: Page::Address,
            began: now,
            on: true,
            since: now,
            dark: Dark::default(),
            minute: MINUTE,
        }
    }

    /// For tests that cannot wait: this is as long as a minute of the setting.
    pub fn with_minute(self, minute: Duration) -> Self {
        Keeper { minute, ..self }
    }

    pub fn is_on(&self) -> bool {
        self.on
    }

    pub fn page(&self) -> Page {
        let done = |s: &Seen| s.setup == Setup::Done;
        if self.seen.as_ref().is_none_or(done) {
            self.page
        } else {
            Page::Setup
        }
    }

    /// When it becomes dark. `None`: it is, or never does.
    pub fn end(&self) -> Option<Instant> {
        let minutes = u32::from(self.dark.minutes());
        (self.on && minutes > 0).then(|| self.since + minutes * self.minute)
    }

    /// How often the picture has moved by now.
    pub(crate) fn moves(&self, now: Instant) -> u64 {
        now.saturating_duration_since(self.began).as_secs() / MOVES.as_secs()
    }

    /// Since when the time runs.
    pub(crate) fn since(&self) -> Instant {
        self.since
    }

    pub(crate) fn minute(&self) -> Duration {
        self.minute
    }

    pub fn work(&mut self, now: Instant) {
        if self.end().is_some_and(|t| now >= t) {
            self.on = false;
        }
    }

    /// The button of the device was pressed. On a dark screen that only turns it on.
    pub fn press(&mut self, now: Instant) {
        self.work(now);
        self.page = match self.page {
            _ if !self.on => Page::Address,
            Page::Setup | Page::Address => Page::Status,
            Page::Status => Page::Eyes,
            Page::Eyes => Page::InUse,
            Page::InUse => Page::Address,
        };
        // Nobody could see that there are other pages.
        if self.page() == Page::Setup {
            self.page = Page::Address;
        }
        self.wake(now);
    }

    pub(crate) fn wake(&mut self, now: Instant) {
        self.on = true;
        self.since = now;
    }

    /// A new address is for a person at the device. That there is none any more is not worth a light.
    pub fn place(&mut self, place: Place, now: Instant) {
        self.work(now);
        let old = self.place.as_ref();
        let moved = place.address.is_some() && old.is_some_and(|o| o.address != place.address);
        self.place = Some(place);
        if moved {
            self.page = Page::Address;
            self.wake(now);
        }
    }

    /// The web role is gone, and with it everybody who watched.
    pub fn alone(&mut self) {
        self.control = None;
        if let Some(s) = &mut self.seen {
            (s.viewers, s.control, s.signal) = (0, None, Signal::Unknown);
        }
    }

    /// The web role says something. `first`: it is a new link, so there is nothing to compare with.
    pub fn seen(&mut self, seen: Seen, first: bool, now: Instant) {
        self.work(now);
        let old = self.seen.replace(seen);
        self.control = seen.control.map(|s| {
            now.checked_sub(Duration::from_secs(s.into()))
                .unwrap_or(now)
        });
        if self.dark != seen.dark {
            self.dark = seen.dark;
            // Whoever chooses this wants to see it lit.
            if seen.dark == Dark::Never {
                self.wake(now);
            }
        }
        let taken = !first && old.is_some_and(|o| o.taken != seen.taken);
        if taken && seen.control.is_some() {
            self.page = Page::InUse;
            self.wake(now);
        }
        self.work(now);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use gluur_core::power::Computer;
    use gluur_core::screen::Keys;

    pub fn nothing() -> Seen {
        Seen {
            setup: Setup::Done,
            signal: Signal::None,
            computer: Computer::Unknown,
            viewers: 0,
            control: None,
            taken: 0,
            dark: Dark::Five,
            keys: Keys::NONE,
            update: None,
        }
    }

    fn min(n: u64) -> Duration {
        Duration::from_secs(60 * n)
    }

    fn place(last: u8) -> Place {
        Place {
            name: "gluur.local".into(),
            address: Some([192, 0, 2, last].into()),
            v6: false,
        }
    }

    const SECOND: Duration = Duration::from_secs(1);

    #[test]
    fn it_becomes_dark_and_a_press_only_wakes_it() {
        let t = Instant::now();
        let mut k = Keeper::new(443, t);
        assert_eq!(
            (k.is_on(), k.page(), k.end()),
            (true, Page::Address, Some(t + min(5)))
        );
        k.press(t + min(4));
        assert_eq!(k.page(), Page::Status);
        k.work(t + min(9) - SECOND);
        assert!(k.is_on());
        k.work(t + min(9));
        assert_eq!((k.is_on(), k.end()), (false, None));
        k.press(t + min(20));
        assert_eq!((k.is_on(), k.page()), (true, Page::Address));
        for p in [Page::Status, Page::Eyes, Page::InUse, Page::Address] {
            k.press(t + min(21));
            assert_eq!(k.page(), p);
        }
        // The time was over, and nobody called `work` in between: this press is one on a dark screen.
        k.press(t + min(40));
        assert_eq!(k.page(), Page::Address);
    }

    #[test]
    fn without_a_user_there_is_only_the_setup_page() {
        let t = Instant::now();
        let mut k = Keeper::new(443, t);
        for setup in [Setup::Open, Setup::Closed] {
            k.seen(Seen { setup, ..nothing() }, true, t);
            assert_eq!(k.page(), Page::Setup);
            k.press(t + min(1));
            assert_eq!(k.page(), Page::Setup);
        }
        assert_eq!(k.end(), Some(t + min(6)));
        k.work(t + min(6));
        assert!(!k.is_on());
        k.seen(nothing(), false, t + min(7));
        assert_eq!((k.is_on(), k.page()), (false, Page::Address));
    }

    #[test]
    fn a_new_address_wakes_it_but_not_the_end_of_one() {
        let t = Instant::now();
        let mut k = Keeper::new(443, t);
        k.place(place(1), t);
        k.press(t);
        k.work(t + min(5));
        k.place(place(1), t + min(6));
        assert!(!k.is_on());
        let none = Place {
            address: None,
            ..place(1)
        };
        k.place(none, t + min(7));
        assert!(!k.is_on());
        k.place(place(1), t + min(8));
        assert_eq!((k.is_on(), k.page()), (true, Page::Address));
        k.press(t + min(9));
        k.place(place(2), t + min(10));
        assert_eq!((k.page(), k.end()), (Page::Address, Some(t + min(15))));
    }

    #[test]
    fn control_wakes_it_and_viewers_do_not() {
        let t = Instant::now();
        let mut k = Keeper::new(443, t);
        k.seen(nothing(), true, t);
        k.work(t + min(5));
        k.seen(
            Seen {
                viewers: 3,
                ..nothing()
            },
            false,
            t + min(6),
        );
        assert!(!k.is_on());
        let used = Seen {
            control: Some(0),
            taken: 1,
            ..nothing()
        };
        k.seen(used, false, t + min(7));
        assert_eq!((k.is_on(), k.page()), (true, Page::InUse));
        assert_eq!(k.control, Some(t + min(7)));
        k.work(t + min(12));
        // The same one came back within a minute: the number is the same.
        k.seen(
            Seen {
                control: None,
                ..used
            },
            false,
            t + min(13),
        );
        k.seen(used, false, t + min(13));
        assert!(!k.is_on());
        k.alone();
        assert_eq!((k.is_on(), k.control), (false, None));
        // A new web role counts from the beginning.
        k.seen(Seen { taken: 0, ..used }, true, t + min(14));
        assert!(!k.is_on());
        // It is over again before we heard of it.
        k.seen(
            Seen {
                taken: 1,
                ..nothing()
            },
            false,
            t + min(15),
        );
        assert!(!k.is_on());
    }

    #[test]
    fn another_time_counts_at_once() {
        let t = Instant::now();
        let with = |dark| Seen { dark, ..nothing() };
        let mut k = Keeper::new(443, t);
        k.seen(with(Dark::Fifteen), true, t);
        assert_eq!(k.end(), Some(t + min(15)));
        // Two minutes have passed already.
        k.seen(with(Dark::One), false, t + min(2));
        assert!(!k.is_on());
        // While it is dark it stays so,
        k.seen(with(Dark::Sixty), false, t + min(3));
        assert!(!k.is_on());
        k.press(t + min(4));
        assert_eq!(k.end(), Some(t + min(64)));
        k.work(t + min(64));
        // but not when somebody wants it lit for ever.
        k.seen(with(Dark::Never), false, t + min(70));
        assert_eq!((k.is_on(), k.end()), (true, None));
        k.work(t + min(100_000));
        assert!(k.is_on());
        k.seen(with(Dark::Five), false, t + min(100_001));
        assert!(!k.is_on());
    }
}
