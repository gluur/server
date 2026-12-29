use std::sync::Arc;
use std::time::{Duration, Instant};

use gluur_core::board::Touch;
use gluur_core::power::{Computer, Press};
use gluur_core::screen::{Facts, Keys, Main, Place, Seen};
use gluur_core::video::Small;
use tiny_screen::Rect;

use crate::Keeper;
use crate::diary::{Diary, Vitals};
use crate::paint::LINES;

/// How bright a screen with colours is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Light {
    Off,
    /// Nobody touched it for a minute.
    Dim,
    Bright,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum View {
    Face,
    Vitals,
    Traffic,
    Picture,
    Storage,
    Computer,
    Events,
    /// Only if an administrator allows it.
    Power,
}

impl View {
    const ALL: [View; 8] = [
        View::Face,
        View::Vitals,
        View::Traffic,
        View::Picture,
        View::Storage,
        View::Computer,
        View::Events,
        View::Power,
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Key {
    Power,
    Reset,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Finger {
    None,
    /// It has done what it could. The next one counts again.
    Used,
    /// It came down there and is here now. When it is gone, that was a tap or a swipe.
    Moves {
        from: (i32, i32),
        at: (i32, i32),
        /// It has been too far away for a tap.
        far: bool,
    },
    /// It is on this key since then.
    Holds {
        key: Key,
        since: Instant,
        from: (i32, i32),
    },
}

/// The highest live picture. This is what 16:9 needs on 240 pixels.
const LIVE: u16 = 136;

/// A finger that goes so far, in pixels, changes the page. That is about 5 mm.
const SWIPE: i32 = 40;
/// One that goes less far than this taps: no finger is quite still.
const STILL: i32 = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    Next,
    Back,
    Home,
}

fn way(from: (i32, i32), at: (i32, i32), far: bool) -> Option<Way> {
    let (x, y) = (at.0 - from.0, at.1 - from.1);
    match (x.abs(), y.abs()) {
        (a, b) if a >= SWIPE && a > b => Some(if x < 0 { Way::Next } else { Way::Back }),
        (a, b) if b >= SWIPE && b > a && y > 0 => Some(Way::Home),
        (a, b) if a.max(b) < STILL && !far => Some(Way::Next),
        _ => None,
    }
}

/// A key must be held for so long, so that nobody presses it by chance.
pub const HOLD: Duration = Duration::from_secs(2);
/// The power button, held for so long, cuts the power.
pub const FORCE: Duration = Duration::from_secs(8);
/// So long it says what was pressed.
const SAID: Duration = Duration::from_secs(2);

/// Decides what a touch screen with colours shows, how bright it is, and what a finger does. The time that it is on is the one of [`Keeper`].
#[derive(Debug)]
pub struct Touched {
    pub(crate) keeper: Keeper,
    size: (i32, i32),
    view: View,
    /// The page that comes first.
    home: View,
    finger: Finger,
    pub(crate) said: Option<(Press, Instant)>,
    /// Movements count from here.
    pub(crate) start: Instant,
    pub(crate) facts: Facts,
    pub(crate) diary: Diary,
    /// What the attached computer shows.
    pub(crate) live: Option<Arc<Small>>,
}

/// The two keys of the page for power, on a screen with this width.
pub(crate) fn key_areas(width: i32) -> [(Key, Rect); 2] {
    let w = (width - 48) / 2;
    [
        (Key::Power, Rect::new(18, 66, w, 112)),
        (Key::Reset, Rect::new(30 + w, 66, w, 112)),
    ]
}

impl Touched {
    /// `size` is the one of the picture.
    pub fn new(keeper: Keeper, size: (u16, u16), now: Instant) -> Self {
        Touched {
            keeper,
            size: (size.0.into(), size.1.into()),
            view: View::Face,
            home: View::Face,
            finger: Finger::None,
            said: None,
            start: now,
            facts: Facts::default(),
            diary: Diary::new(now),
            live: None,
        }
    }

    /// What was measured now. Call it at regular times.
    pub fn measured(&mut self, vitals: Vitals) {
        self.diary.measured(vitals);
    }

    /// The room for a picture of the attached computer, if that is to be seen now.
    pub fn room(&self, now: Instant) -> Option<(u16, u16)> {
        let lit = self.light(now) != Light::Off;
        let is = lit && self.view == View::Picture && !self.is_busy();
        is.then(|| (self.size.0.clamp(16, 320) as u16, LIVE))
    }

    pub fn live(&mut self, small: Option<Small>) {
        self.live = small.map(Arc::new);
    }

    pub fn facts(&mut self, facts: Facts) {
        self.facts = facts;
    }

    /// The picture has another size from now on.
    pub fn resized(&mut self, size: (u16, u16), now: Instant) {
        self.size = (size.0.into(), size.1.into());
        self.other_picture(now);
    }

    fn views(&self) -> impl Iterator<Item = View> {
        let keys = self.keys() != Keys::NONE;
        View::ALL
            .into_iter()
            .filter(move |v| *v != View::Power || keys)
    }

    /// Which page this is, and how many there are.
    pub(crate) fn place_of_view(&self) -> (u8, u8) {
        let at = self.views().position(|v| v == self.view).unwrap_or(0);
        (at as u8, self.views().count() as u8)
    }

    fn dims(&self) -> Instant {
        self.keeper.since() + self.keeper.minute()
    }

    pub fn light(&self, now: Instant) -> Light {
        match self.keeper.is_on() {
            false => Light::Off,
            true if now < self.dims() => Light::Bright,
            true => Light::Dim,
        }
    }

    pub(crate) fn view(&self) -> View {
        self.view
    }

    /// The key that a finger holds, and for how long.
    pub(crate) fn held(&self, now: Instant) -> Option<(Key, Duration)> {
        match self.finger {
            Finger::Holds { key, since, .. } => Some((key, now.saturating_duration_since(since))),
            _ => None,
        }
    }

    pub(crate) fn keys(&self) -> Keys {
        self.keeper.seen.map_or(Keys::NONE, |s| s.keys)
    }

    pub(crate) fn computer(&self) -> Computer {
        self.keeper.seen.map_or(Computer::Unknown, |s| s.computer)
    }

    /// When [`Self::work`] has something to do, apart from the next picture of a movement.
    pub fn end(&self, now: Instant) -> Option<Instant> {
        let light = match self.light(now) {
            Light::Bright => Some(
                self.keeper
                    .end()
                    .map_or(self.dims(), |e| e.min(self.dims())),
            ),
            _ => self.keeper.end(),
        };
        let held = match self.finger {
            Finger::Holds {
                key: Key::Power,
                since,
                ..
            } if now < since + HOLD => Some(since + HOLD),
            Finger::Holds {
                key: Key::Power,
                since,
                ..
            } => Some(since + FORCE),
            Finger::Holds {
                key: Key::Reset,
                since,
                ..
            } => Some(since + HOLD),
            _ => None,
        };
        let said = self.said.map(|(_, t)| t + SAID);
        [light, held, said].into_iter().flatten().min()
    }

    /// What the time brings. A key can have been held for long enough.
    pub fn work(&mut self, now: Instant) -> Option<Press> {
        self.settle(now);
        let press = match self.held(now)? {
            (Key::Reset, time) if time >= HOLD => Press::Reset,
            // A computer that is off has no power to cut.
            (Key::Power, time) if time >= FORCE && self.computer() != Computer::Off => Press::Long,
            _ => return None,
        };
        Some(self.pressed(press, now))
    }

    /// Everything of that apart from the keys.
    fn settle(&mut self, now: Instant) {
        if self.said.is_some_and(|(_, t)| now >= t + SAID) {
            self.said = None;
        }
        if let Some((key, _)) = self.held(now) {
            if self.can(key) {
                // The screen stays on as long as the finger is there.
                self.keeper.wake(now);
            } else {
                self.finger = Finger::Used;
            }
        }
        self.keeper.work(now);
        if self.view == View::Power
            && (self.light(now) != Light::Bright || self.keys() == Keys::NONE)
        {
            self.view = self.home;
        }
        if self.view != View::Picture || self.light(now) == Light::Off {
            // It would be old when somebody comes back.
            self.live = None;
        }
        // The face came because of something, and that is over.
        let used = self.keeper.control.is_some();
        if self.view == View::Face && !used && self.light(now) != Light::Bright {
            self.view = self.home;
        }
    }

    /// An administrator chose the page that comes first.
    pub fn main(&mut self, main: Main, now: Instant) {
        let home = match main {
            Main::Vitals => View::Vitals,
            Main::Traffic => View::Traffic,
            Main::Picture => View::Picture,
            Main::Storage => View::Storage,
            Main::Computer => View::Computer,
            Main::Events => View::Events,
            Main::Face | Main::Address | Main::Status => View::Face,
        };
        if home != self.home {
            (self.home, self.view) = (home, home);
            self.other_picture(now);
        }
    }

    /// Whoever changes how it looks wants to see that.
    fn other_picture(&mut self, now: Instant) {
        if !matches!(self.finger, Finger::None) {
            // It came down on another picture.
            self.finger = Finger::Used;
        }
        self.keeper.wake(now);
    }

    /// The rights can end, and the computer can lose its buttons, while a finger is there.
    fn can(&self, key: Key) -> bool {
        let keys = self.keys();
        let is = match key {
            Key::Power => keys.power,
            Key::Reset => keys.reset,
        };
        is && self.view == View::Power && !self.is_busy()
    }

    /// A page that is more important than what a finger wants.
    fn is_busy(&self) -> bool {
        self.keeper.page() == crate::Page::Setup
            || self.keeper.seen.is_some_and(|s| s.update.is_some())
            || self.said.is_some()
    }

    fn pressed(&mut self, press: Press, now: Instant) -> Press {
        self.finger = Finger::Used;
        self.said = Some((press, now));
        self.view = self.home;
        self.keeper.wake(now);
        press
    }

    /// The finger, with a place in the picture. Call this before [`Self::work`]: if both are late, a finger that is already gone must not
    /// count as one that still holds the key.
    pub fn touch(&mut self, touch: Touch, now: Instant) -> Option<Press> {
        self.settle(now);
        match (touch, self.finger) {
            (Touch::Lost, _) => self.finger = Finger::Used,
            (Touch::At(x, y), Finger::None) => {
                let bright = self.light(now) == Light::Bright;
                if self.light(now) == Light::Off {
                    self.view = self.home;
                }
                self.keeper.wake(now);
                self.finger = if !bright {
                    // What was there could not be read.
                    Finger::Used
                } else {
                    let key = self.key_at(x, y).filter(|k| self.can(*k));
                    let from = (x, y);
                    let moves = Finger::Moves {
                        from,
                        at: from,
                        far: false,
                    };
                    key.map_or(moves, |key| Finger::Holds {
                        key,
                        since: now,
                        from,
                    })
                };
            }
            (Touch::At(x, y), Finger::Holds { key, from, .. }) => {
                self.keeper.wake(now);
                if self.key_at(x, y) != Some(key) {
                    // It may be on its way to another page, but it will not press the key any more.
                    self.finger = Finger::Moves {
                        from,
                        at: (x, y),
                        far: true,
                    };
                }
            }
            (Touch::At(x, y), Finger::Moves { from, far, .. }) => {
                self.keeper.wake(now);
                let gone = (x - from.0).abs().max((y - from.1).abs());
                self.finger = Finger::Moves {
                    from,
                    at: (x, y),
                    far: far || gone >= STILL,
                };
            }
            (Touch::At(..), _) => self.keeper.wake(now),
            (Touch::Up, finger) => {
                self.finger = Finger::None;
                match finger {
                    Finger::Moves { from, at, far } if !self.is_busy() => {
                        if let Some(way) = way(from, at, far) {
                            self.view = self.next(way);
                        }
                    }
                    Finger::Holds {
                        key: Key::Power,
                        since,
                        ..
                    } if now >= since + HOLD => {
                        let press = self.pressed(Press::Short, now);
                        self.finger = Finger::None;
                        return Some(press);
                    }
                    _ => {}
                }
            }
        }
        None
    }

    fn next(&self, way: Way) -> View {
        let views: Vec<View> = self.views().collect();
        let (n, at) = (views.len(), usize::from(self.place_of_view().0));
        match way {
            Way::Next => views[(at + 1) % n],
            Way::Back => views[(at + n - 1) % n],
            Way::Home => self.home,
        }
    }

    fn key_at(&self, x: i32, y: i32) -> Option<Key> {
        let y = y - (self.size.1 - i32::from(LINES)).max(0) / 2;
        let inside =
            |r: &Rect| (r.x..r.x + r.width).contains(&x) && (r.y..r.y + r.height).contains(&y);
        let areas = key_areas(self.size.0);
        areas.iter().find(|(_, r)| inside(r)).map(|(k, _)| *k)
    }

    /// Something that a person at the device should see brings the face back.
    fn noticed(&mut self, change: impl FnOnce(&mut Keeper), now: Instant) {
        self.keeper.work(now);
        let before = self.keeper.since();
        change(&mut self.keeper);
        if self.keeper.since() != before {
            self.view = View::Face;
        }
        self.settle(now);
    }

    pub fn place(&mut self, place: Place, now: Instant) {
        self.diary.place(self.keeper.place.as_ref(), &place, now);
        self.noticed(|k| k.place(place, now), now);
    }

    pub fn alone(&mut self, now: Instant) {
        self.keeper.alone();
        self.facts = Facts {
            images: self.facts.images,
            settings: self.facts.settings,
            ..Facts::default()
        };
        self.live = None;
        // Nobody could take what a finger wants now.
        if let Some(s) = &mut self.keeper.seen {
            (s.keys, s.update) = (Keys::NONE, None);
        }
        self.settle(now);
    }

    pub fn seen(&mut self, seen: Seen, first: bool, now: Instant) {
        let updating = |k: &Keeper| k.seen.is_some_and(|s| s.update.is_some());
        let before = updating(&self.keeper);
        let old = self.keeper.seen.filter(|_| !first);
        self.diary.seen(old.as_ref(), &seen, now);
        self.noticed(|k| k.seen(seen, first, now), now);
        // Only somebody who turned it on in the page.
        let same = |o: &Seen| o.wanted != seen.wanted && o.taken == seen.taken;
        if old.as_ref().is_some_and(same) {
            self.view = self.home;
        }
        // Whoever is at the device should not unplug it now.
        if !before && updating(&self.keeper) {
            self.view = View::Face;
            self.keeper.wake(now);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keeper::tests::nothing;

    const S: Duration = Duration::from_secs(1);
    const BOTH: Keys = Keys {
        power: true,
        reset: true,
    };
    const AWAY: Touch = Touch::At(150, 230);
    const POWER: Touch = Touch::At(80, 120);
    const RESET: Touch = Touch::At(220, 120);

    fn with(keys: Keys, t: Instant) -> Touched {
        let mut s = Touched::new(Keeper::new(443, t), (300, 240), t);
        let seen = Seen {
            keys,
            computer: Computer::On,
            ..nothing()
        };
        s.seen(seen, true, t);
        s
    }

    fn tap(s: &mut Touched, now: Instant) {
        assert_eq!(s.touch(AWAY, now), None);
        assert_eq!(s.touch(Touch::Up, now), None);
    }

    /// From the middle, so far to the right and down.
    fn swipe(s: &mut Touched, x: i32, y: i32, now: Instant) {
        for part in 0..=4 {
            let at = Touch::At(150 + x * part / 4, 60 + y * part / 4);
            assert_eq!(s.touch(at, now), None);
        }
        assert_eq!(s.touch(Touch::Up, now), None);
    }

    #[test]
    fn the_main_page_comes_first_and_the_face_only_for_a_while() {
        let start = Instant::now();
        let mut t = Touched::new(Keeper::new(443, start), (240, 240), start);
        let tap = |t: &mut Touched, now| {
            t.touch(Touch::At(5, 235), now);
            t.touch(Touch::Up, now);
        };
        let seen = Seen {
            setup: gluur_core::screen::Setup::Done,
            ..nothing()
        };
        t.seen(seen, true, start);
        t.main(Main::Traffic, start);
        assert_eq!(t.view(), View::Traffic);
        tap(&mut t, start);
        assert_eq!(t.view(), View::Picture);
        // Down.
        t.touch(Touch::At(100, 40), start);
        t.touch(Touch::At(100, 140), start);
        t.touch(Touch::Up, start);
        assert_eq!(t.view(), View::Traffic);
        // Somebody takes control: that is more important, as long as it lasts.
        let used = Seen {
            taken: 1,
            control: Some(0),
            viewers: 1,
            ..seen
        };
        t.seen(used, false, start + Duration::from_secs(1));
        assert_eq!(t.view(), View::Face);
        let late = start + 2 * crate::MINUTE;
        t.work(late);
        assert_eq!(t.view(), View::Face);
        t.seen(Seen { taken: 1, ..seen }, false, late);
        assert_eq!(t.view(), View::Traffic);
        // Turned on in the page.
        let wanted = Seen {
            taken: 1,
            wanted: 1,
            ..seen
        };
        tap(&mut t, late);
        t.seen(wanted, false, late);
        assert_eq!((t.view(), t.light(late)), (View::Traffic, Light::Bright));
    }

    #[test]
    fn swipes_go_both_ways_and_down_is_the_face() {
        let t = Instant::now();
        let mut s = with(Keys::NONE, t);
        assert_eq!(s.place_of_view(), (0, 7));
        for (x, y, view) in [
            (-60, 10, View::Vitals),
            (-60, -30, View::Traffic),
            (60, 0, View::Vitals),
            // Too short for a swipe and too far for a tap, up, and neither.
            (-30, 0, View::Vitals),
            (0, -60, View::Vitals),
            (50, 50, View::Vitals),
            (10, 5, View::Traffic),
            (5, 60, View::Face),
            (60, 0, View::Events),
            (-60, 0, View::Face),
        ] {
            swipe(&mut s, x, y, t);
            assert_eq!(s.view(), view, "{x} {y}");
        }
        // There and back again is no tap.
        for at in [AWAY, POWER, AWAY] {
            s.touch(at, t);
        }
        s.touch(Touch::Up, t);
        assert_eq!(s.view(), View::Face);
        // From a key to another page.
        let mut s = at_power(t);
        assert_eq!(s.place_of_view(), (7, 8));
        s.touch(RESET, t);
        s.touch(POWER, t + S);
        assert_eq!(s.touch(Touch::Up, t + 9 * S), None);
        assert_eq!(s.view(), View::Face);
    }

    /// On the page for power.
    fn at_power(t: Instant) -> Touched {
        let mut s = with(BOTH, t);
        swipe(&mut s, 60, 0, t);
        assert_eq!(s.view(), View::Power);
        s
    }

    #[test]
    fn taps_go_round_and_the_power_page_must_be_allowed() {
        let t = Instant::now();
        for (keys, count) in [(Keys::NONE, 7), (BOTH, 8)] {
            let mut s = with(keys, t);
            for i in 0..=count {
                assert_eq!(s.view(), View::ALL[i % count]);
                tap(&mut s, t);
            }
        }
        // The setting ends while the page is there.
        let mut s = at_power(t);
        s.seen(nothing(), false, t + S);
        assert_eq!(s.view(), View::Face);
    }

    #[test]
    fn it_dims_and_turns_off_and_the_first_touch_only_wakes() {
        let t = Instant::now();
        let mut s = with(BOTH, t);
        tap(&mut s, t);
        assert_eq!((s.light(t), s.end(t)), (Light::Bright, Some(t + 60 * S)));
        s.work(t + 60 * S);
        let dim = t + 61 * S;
        assert_eq!((s.light(dim), s.end(dim)), (Light::Dim, Some(t + 300 * S)));
        tap(&mut s, dim);
        assert_eq!((s.light(dim), s.view()), (Light::Bright, View::Vitals));
        s.work(dim + 300 * S);
        let off = dim + 301 * S;
        assert_eq!((s.light(off), s.end(off)), (Light::Off, None));
        tap(&mut s, off);
        assert_eq!((s.light(off), s.view()), (Light::Bright, View::Face));
        // Nobody finds the keys of somebody else.
        let mut s = at_power(t);
        s.work(t + 60 * S);
        assert_eq!(s.view(), View::Face);
    }

    #[test]
    fn the_power_key_presses_after_two_seconds_and_forces_after_eight() {
        let t = Instant::now();
        let up = |after: Duration| {
            let mut s = at_power(t);
            assert_eq!(s.touch(POWER, t), None);
            assert_eq!(s.work(t + after), None);
            s.touch(Touch::Up, t + after)
        };
        assert_eq!(up(S), None);
        assert_eq!(up(2 * S - S / 100), None);
        assert_eq!(up(2 * S), Some(Press::Short));
        assert_eq!(up(7 * S), Some(Press::Short));

        let mut s = at_power(t);
        s.touch(POWER, t);
        assert_eq!(s.end(t), Some(t + 2 * S));
        assert_eq!(s.end(t + 3 * S), Some(t + 8 * S));
        assert_eq!(s.work(t + 8 * S), Some(Press::Long));
        // Only once, and letting go does nothing more.
        assert_eq!(s.work(t + 9 * S), None);
        assert_eq!(s.touch(POWER, t + 9 * S), None);
        assert_eq!(s.touch(Touch::Up, t + 9 * S), None);
        assert_eq!(s.view(), View::Face);

        // We were late, and nobody knows for how long it was held. The mild press is the safe one.
        let mut s = at_power(t);
        s.touch(POWER, t);
        assert_eq!(s.touch(Touch::Up, t + 9 * S), Some(Press::Short));
        assert_eq!(s.work(t + 9 * S), None);
        tap(&mut s, t + 12 * S);
        assert_eq!(s.view(), View::Vitals);
    }

    #[test]
    fn a_computer_that_is_off_is_never_forced() {
        let t = Instant::now();
        let mut s = at_power(t);
        let off = Seen {
            keys: BOTH,
            computer: Computer::Off,
            ..nothing()
        };
        s.seen(off, false, t);
        s.touch(POWER, t);
        assert_eq!(s.work(t + 20 * S), None);
        assert_eq!(s.touch(Touch::Up, t + 20 * S), Some(Press::Short));
    }

    #[test]
    fn reset_comes_at_two_seconds() {
        let t = Instant::now();
        let mut s = at_power(t);
        s.touch(RESET, t);
        assert_eq!(s.work(t + S), None);
        assert_eq!(s.work(t + 2 * S), Some(Press::Reset));
        assert_eq!(s.touch(Touch::Up, t + 3 * S), None);
    }

    #[test]
    fn everything_unclear_cancels() {
        let t = Instant::now();
        let later = t + 3 * S;
        type End = fn(&mut Touched, Instant);
        let ends: [(&str, End); 6] = [
            ("away", |s, t| {
                s.touch(AWAY, t);
                s.touch(POWER, t);
            }),
            ("lost", |s, t| {
                s.touch(Touch::Lost, t);
            }),
            ("the other key", |s, t| {
                s.touch(RESET, t);
            }),
            ("not allowed", |s, t| s.seen(nothing(), false, t)),
            ("no web role", |s, t| s.alone(t)),
            ("somebody takes control", |s, t| {
                let taken = Seen {
                    keys: BOTH,
                    control: Some(0),
                    taken: 1,
                    ..nothing()
                };
                s.seen(taken, false, t);
            }),
        ];
        for (name, end) in ends {
            let mut s = at_power(t);
            s.touch(POWER, t);
            end(&mut s, t + S);
            assert_eq!(s.work(later), None, "{name}");
            assert_eq!(s.work(t + 9 * S), None, "{name}");
            assert_eq!(s.touch(Touch::Up, t + 9 * S), None, "{name}");
        }
        // One of the keys has no wire.
        let mut s = at_power(t);
        let one = Seen {
            keys: Keys {
                power: true,
                reset: false,
            },
            ..nothing()
        };
        s.seen(one, false, t);
        s.touch(RESET, t);
        assert_eq!(s.work(later), None);
    }

    #[test]
    fn an_update_and_control_bring_the_face_back() {
        let t = Instant::now();
        let mut s = with(Keys::NONE, t);
        tap(&mut s, t);
        s.work(t + 400 * S);
        let now = t + 500 * S;
        let update = Seen {
            update: Some(3),
            ..nothing()
        };
        s.seen(update, false, now);
        assert_eq!((s.light(now), s.view()), (Light::Bright, View::Face));
        tap(&mut s, now);
        assert_eq!(s.view(), View::Face);
        s.seen(nothing(), false, now);
        tap(&mut s, now);
        let taken = Seen {
            control: Some(0),
            taken: 1,
            ..nothing()
        };
        s.seen(taken, false, now + S);
        assert_eq!(s.view(), View::Face);
    }
}
