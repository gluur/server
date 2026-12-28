use std::time::{Duration, Instant};

use gluur_core::board::Touch;
use gluur_core::power::{Computer, Press};
use gluur_core::screen::{Keys, Place, Seen};
use tiny_screen::Rect;

use crate::Keeper;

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
    Details,
    Power,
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
    /// When it is gone, that was a tap.
    Tap,
    /// It is on this key since then.
    Holds(Key, Instant),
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
    finger: Finger,
    pub(crate) said: Option<(Press, Instant)>,
    /// Movements count from here.
    pub(crate) start: Instant,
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
            finger: Finger::None,
            said: None,
            start: now,
        }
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
            Finger::Holds(key, since) => Some((key, now.saturating_duration_since(since))),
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
            Finger::Holds(Key::Power, since) if now < since + HOLD => Some(since + HOLD),
            Finger::Holds(Key::Power, since) => Some(since + FORCE),
            Finger::Holds(Key::Reset, since) => Some(since + HOLD),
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
            self.view = View::Face;
        }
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
        self.view = View::Face;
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
                    self.view = View::Face;
                }
                self.keeper.wake(now);
                self.finger = if !bright {
                    // What was there could not be read.
                    Finger::Used
                } else {
                    let key = self.key_at(x, y).filter(|k| self.can(*k));
                    key.map_or(Finger::Tap, |k| Finger::Holds(k, now))
                };
            }
            (Touch::At(x, y), Finger::Holds(key, _)) => {
                self.keeper.wake(now);
                if self.key_at(x, y) != Some(key) {
                    self.finger = Finger::Used;
                }
            }
            (Touch::At(..), _) => self.keeper.wake(now),
            (Touch::Up, finger) => {
                self.finger = Finger::None;
                match finger {
                    Finger::Tap if !self.is_busy() => self.view = self.next(),
                    Finger::Holds(Key::Power, since) if now >= since + HOLD => {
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

    fn next(&self) -> View {
        match self.view {
            View::Face => View::Details,
            View::Details if self.keys() != Keys::NONE => View::Power,
            View::Details | View::Power => View::Face,
        }
    }

    fn key_at(&self, x: i32, y: i32) -> Option<Key> {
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
        self.noticed(|k| k.place(place, now), now);
    }

    pub fn alone(&mut self, now: Instant) {
        self.keeper.alone();
        // Nobody could take what a finger wants now.
        if let Some(s) = &mut self.keeper.seen {
            (s.keys, s.update) = (Keys::NONE, None);
        }
        self.settle(now);
    }

    pub fn seen(&mut self, seen: Seen, first: bool, now: Instant) {
        let updating = |k: &Keeper| k.seen.is_some_and(|s| s.update.is_some());
        let before = updating(&self.keeper);
        self.noticed(|k| k.seen(seen, first, now), now);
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

    /// On the page for power.
    fn at_power(t: Instant) -> Touched {
        let mut s = with(BOTH, t);
        tap(&mut s, t);
        tap(&mut s, t);
        assert_eq!(s.view(), View::Power);
        s
    }

    #[test]
    fn taps_go_round_and_the_power_page_must_be_allowed() {
        let t = Instant::now();
        for (keys, views) in [
            (Keys::NONE, vec![View::Details, View::Face, View::Details]),
            (BOTH, vec![View::Details, View::Power, View::Face]),
        ] {
            let mut s = with(keys, t);
            assert_eq!(s.view(), View::Face);
            for v in views {
                tap(&mut s, t);
                assert_eq!(s.view(), v);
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
        assert_eq!((s.light(dim), s.view()), (Light::Bright, View::Details));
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
        assert_eq!(s.view(), View::Details);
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
