use std::time::{Duration, Instant};

use gluur_core::power::Computer;
use gluur_core::screen::{Dark, Main, Place, Seen, Setup};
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

/// So often in an hour news can turn it on. A computer that turns its picture off and on again all the time must not keep it lit.
const NEWS: usize = 6;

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
    /// The page that comes first.
    home: Page,
    /// The start. The picture moves with the time since then, so that it is at another place after each press too.
    began: Instant,
    on: bool,
    /// The time runs from here.
    since: Instant,
    dark: Dark,
    minute: Duration,
    /// News turns it on, because maybe nobody can reach a button.
    tells: bool,
    /// When news did that, in the last hour.
    told: Vec<Instant>,
    /// Whether there was a picture, and what the computer did, when that was known for the last time.
    picture: Option<bool>,
    computer: Computer,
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
            home: Page::Address,
            began: now,
            on: true,
            since: now,
            dark: Dark::default(),
            minute: MINUTE,
            tells: false,
            told: Vec::new(),
            picture: None,
            computer: Computer::Unknown,
        }
    }

    /// For tests that cannot wait: this is as long as a minute of the setting.
    pub fn with_minute(self, minute: Duration) -> Self {
        Keeper { minute, ..self }
    }

    /// Not only control and a new address turn it on, but all news. For screens that nobody can touch.
    pub fn with_news(self) -> Self {
        Keeper {
            tells: true,
            ..self
        }
    }

    /// Turns it on because of news, if that is not too often. The page changes only if it was dark, because somebody may be reading.
    fn news(&mut self, page: Page, now: Instant) {
        if !self.tells {
            return;
        }
        self.told.retain(|t| now < *t + 60 * self.minute);
        // One thing often brings another one, such as a login and a new viewer.
        let just = self.told.last().is_some_and(|t| now < *t + self.minute);
        if just || self.told.len() >= NEWS {
            return;
        }
        self.told.push(now);
        if !self.on {
            self.page = page;
        }
        self.wake(now);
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
            _ if !self.on => self.home,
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

    /// An administrator chose the page that comes first.
    pub fn main(&mut self, main: Main, now: Instant) {
        let home = match main {
            Main::Status => Page::Status,
            Main::Face => Page::Eyes,
            _ => Page::Address,
        };
        if home != self.home {
            (self.home, self.page) = (home, home);
            self.wake(now);
        }
    }

    /// Somebody wants to see it now.
    pub fn show_now(&mut self, now: Instant) {
        self.wake(now);
    }

    pub(crate) fn wake(&mut self, now: Instant) {
        self.on = true;
        self.since = now;
    }

    /// A new address is for a person at the device. That there is none any more is only news.
    pub fn place(&mut self, place: Place, now: Instant) {
        self.work(now);
        let old = self.place.as_ref();
        let moved = place.address.is_some() && old.is_some_and(|o| o.address != place.address);
        let there = |p: &Place| p.address.is_some() || p.v6;
        let gone = old.is_some_and(there) && !there(&place);
        self.place = Some(place);
        if gone {
            self.news(Page::Address, now);
        }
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
        if let Some(page) = self.what_is_new(old.filter(|_| !first), &seen) {
            self.news(page, now);
        }
        if !first && old.is_some_and(|o| o.wanted != seen.wanted) {
            self.page = self.home;
            self.wake(now);
        }
        let taken = !first && old.is_some_and(|o| o.taken != seen.taken);
        if taken && seen.control.is_some() {
            self.page = Page::InUse;
            self.wake(now);
        }
        self.work(now);
    }

    /// The page for what a person at the device may want to know. `old` is `None` if there is nothing to compare with.
    fn what_is_new(&mut self, old: Option<Seen>, seen: &Seen) -> Option<Page> {
        let picture = match seen.signal {
            Signal::Unknown => self.picture,
            Signal::None => Some(false),
            Signal::Unusable(_) | Signal::Active { .. } => Some(true),
        };
        let computer = match seen.computer {
            Computer::Unknown => self.computer,
            c => c,
        };
        let known = self.picture.is_some() && self.picture != picture
            || self.computer != Computer::Unknown && self.computer != computer;
        (self.picture, self.computer) = (picture, computer);
        let old = old?;
        if seen.failed && !old.failed {
            Some(Page::Address)
        } else if seen.viewers > old.viewers || old.control.is_some() && seen.control.is_none() {
            Some(Page::InUse)
        } else if known {
            Some(Page::Status)
        } else {
            (seen.logins != old.logins).then_some(Page::Address)
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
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
            failed: false,
            logins: 0,
            wanted: 0,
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
    fn a_press_on_a_dark_screen_shows_the_main_page() {
        let start = Instant::now();
        let mut k = Keeper::new(443, start);
        k.main(Main::Status, start);
        assert_eq!(k.page(), Page::Status);
        k.press(start);
        assert_eq!(k.page(), Page::Eyes);
        let late = start + 10 * MINUTE;
        k.work(late);
        assert!(!k.is_on());
        // The same again changes nothing.
        k.main(Main::Status, late);
        assert!(!k.is_on());
        k.press(late);
        assert!(k.is_on() && k.page() == Page::Status);
    }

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

    /// Each kind of news, on a dark screen: what was before, what is then, and the page for it.
    fn all_news() -> [(Seen, Seen, Page); 9] {
        let active = Signal::Active {
            width: 1920,
            height: 1080,
            fps: 60,
        };
        let n = nothing();
        let on = Seen {
            signal: active,
            computer: Computer::On,
            ..n
        };
        let with = |computer| Seen { computer, ..n };
        let used = Seen {
            control: Some(9),
            ..n
        };
        [
            (n, Seen { logins: 1, ..n }, Page::Address),
            (n, Seen { viewers: 1, ..n }, Page::InUse),
            (used, n, Page::InUse),
            (n, Seen { failed: true, ..n }, Page::Address),
            (
                n,
                Seen {
                    signal: active,
                    ..n
                },
                Page::Status,
            ),
            (
                on,
                Seen {
                    signal: n.signal,
                    ..on
                },
                Page::Status,
            ),
            (with(Computer::Off), with(Computer::On), Page::Status),
            (with(Computer::On), with(Computer::Off), Page::Status),
            (with(Computer::On), with(Computer::Blinking), Page::Status),
        ]
    }

    #[test]
    fn news_wakes_a_screen_that_nobody_can_touch() {
        let t = Instant::now();
        for (i, (before, then, page)) in all_news().into_iter().enumerate() {
            for tells in [true, false] {
                let mut k = Keeper::new(443, t);
                if tells {
                    k = k.with_news();
                }
                k.seen(before, true, t);
                k.work(t + min(5));
                assert!(!k.is_on());
                k.seen(then, false, t + min(7));
                assert_eq!(k.is_on(), tells, "news {i}");
                assert!(!tells || k.page() == page, "news {i}: {:?}", k.page());
                // It is no news when it is said again.
                k.work(t + min(12));
                k.seen(then, false, t + min(13));
                assert!(!k.is_on());
                // A new web role says it for the first time, so there is nothing to compare with.
                let mut k = Keeper::new(443, t).with_news();
                k.seen(before, true, t);
                k.work(t + min(5));
                k.seen(then, true, t + min(7));
                assert!(!k.is_on());
            }
        }
    }

    #[test]
    fn what_is_not_known_for_a_moment_is_no_news() {
        let t = Instant::now();
        let mut k = Keeper::new(443, t).with_news();
        let on = Seen {
            computer: Computer::On,
            ..nothing()
        };
        k.seen(on, true, t);
        k.work(t + min(5));
        let unknown = Seen {
            signal: Signal::Unknown,
            computer: Computer::Unknown,
            ..on
        };
        k.seen(unknown, false, t + min(6));
        k.seen(on, false, t + min(7));
        assert!(!k.is_on());
        k.seen(unknown, false, t + min(8));
        let off = Seen {
            computer: Computer::Off,
            ..on
        };
        k.seen(off, false, t + min(9));
        assert!(k.is_on());
    }

    #[test]
    fn news_without_end_does_not_keep_it_lit() {
        let t = Instant::now();
        let mut k = Keeper::new(443, t).with_news();
        k.seen(nothing(), true, t);
        k.work(t + min(5));
        let mut lit = 0;
        for n in 1..=600 {
            let now = t + min(5) + n * 6 * SECOND;
            let viewers = (n % 2) as u8;
            k.seen(
                Seen {
                    viewers,
                    ..nothing()
                },
                false,
                now,
            );
            lit += u32::from(k.is_on());
        }
        assert!((50..=120).contains(&lit), "{lit}");
        // Somebody in the page, control and a new address always can,
        let wanted = Seen {
            wanted: 1,
            ..nothing()
        };
        assert!(!k.is_on());
        k.seen(wanted, false, t + min(65));
        assert_eq!((k.is_on(), k.page()), (true, Page::Address));
        // and an hour later news can again.
        k.work(t + min(75));
        assert!(!k.is_on());
        k.seen(
            Seen {
                viewers: 1,
                ..wanted
            },
            false,
            t + min(130),
        );
        assert_eq!((k.is_on(), k.page()), (true, Page::InUse));
    }

    #[test]
    fn news_does_not_take_a_page_away_from_somebody() {
        let t = Instant::now();
        let mut k = Keeper::new(443, t).with_news();
        k.seen(nothing(), true, t);
        k.press(t);
        let seen = Seen {
            viewers: 1,
            ..nothing()
        };
        k.seen(seen, false, t + min(4));
        assert_eq!((k.page(), k.end()), (Page::Status, Some(t + min(9))));
    }

    #[test]
    fn a_lost_network_is_news() {
        let t = Instant::now();
        let mut k = Keeper::new(443, t).with_news();
        k.place(place(1), t);
        k.work(t + min(5));
        let v6 = Place {
            address: None,
            v6: true,
            ..place(1)
        };
        k.place(v6.clone(), t + min(6));
        assert!(!k.is_on());
        k.place(Place { v6: false, ..v6 }, t + min(7));
        assert_eq!((k.is_on(), k.page()), (true, Page::Address));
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
