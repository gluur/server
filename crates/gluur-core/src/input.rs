//! Keyboard, mouse and power buttons, from the web role to the input role.

use std::time::{Duration, Instant};

use crate::link::Message;
use crate::power::{Press, SupplyAsk};
use crate::wire::{Bad, Fields};

/// The largest mouse position; the same range as in the USB report.
pub const MOUSE_MAX: u16 = 32767;
/// Left, right, middle, back and forward.
const BUTTONS: u8 = 0x1f;
/// USB usage codes of ordinary keys: from A up to the last key of an extended keypad.
/// The keys from 0xE0 on (Ctrl, Shift, Alt, Win) are sent as modifiers.
const KEYS: std::ops::RangeInclusive<u8> = 0x04..=0xdd;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToInput {
    /// All keys that are down now, as in a USB boot keyboard report. Unused places are 0.
    Keyboard { modifiers: u8, keys: [u8; 6] },
    /// The same from a page that says it again every 50 ms while a key is down, see [`Grip`].
    Typed {
        modifiers: u8,
        keys: [u8; 6],
        /// How long each key has been down by the clock of the page, in steps of 4 ms; 255 for all that is longer. Pages up to 0.1.0-rc.6 do
        /// not say it.
        ages: Option<[u8; 6]>,
    },
    /// Position on the screen from 0 to [`MOUSE_MAX`], all buttons that are down, and wheel steps.
    Mouse {
        buttons: u8,
        x: u16,
        y: u16,
        wheel: i8,
    },
    /// The same for a mouse that says how far it moved. Some start menus understand only that.
    Move {
        buttons: u8,
        dx: i8,
        dy: i8,
        wheel: i8,
    },
    /// Let go of all keys and mouse buttons.
    Release,
    /// The same because the page is silent. What was down does not come back when the page only says it again, see [`Grip`].
    Silent,
    /// Press the power or reset button. The input role decides whether it may, and for how long.
    Press(Press),
    /// Switch the supply of the computer, or say what happens after a power cut. The input role decides whether it may.
    Supply(SupplyAsk),
}

impl ToInput {
    /// Checks the values. [`Message::read`] does this for everything that is received.
    pub fn check(&self) -> Result<(), Bad> {
        match self {
            ToInput::Keyboard { keys, .. } | ToInput::Typed { keys, .. } => {
                for (i, k) in keys.iter().enumerate() {
                    if *k != 0 && (!KEYS.contains(k) || keys[..i].contains(k)) {
                        return Err(Bad::Value("key"));
                    }
                }
            }
            ToInput::Mouse {
                buttons,
                x,
                y,
                wheel,
            } => {
                if buttons & !BUTTONS != 0 {
                    return Err(Bad::Value("button"));
                }
                if *x > MOUSE_MAX || *y > MOUSE_MAX {
                    return Err(Bad::Value("mouse position"));
                }
                if *wheel == i8::MIN {
                    return Err(Bad::Value("wheel"));
                }
            }
            ToInput::Move {
                buttons,
                dx,
                dy,
                wheel,
            } => {
                if buttons & !BUTTONS != 0 {
                    return Err(Bad::Value("button"));
                }
                if [dx, dy, wheel].contains(&&i8::MIN) {
                    return Err(Bad::Value("move"));
                }
            }
            ToInput::Release | ToInput::Silent | ToInput::Press(_) | ToInput::Supply(_) => {}
        }
        Ok(())
    }
}

impl Message for ToInput {
    const MAX: usize = 16;

    fn write(&self, out: &mut Vec<u8>) {
        match self {
            ToInput::Keyboard { modifiers, keys } => {
                out.extend_from_slice(&[1, *modifiers]);
                out.extend_from_slice(keys);
            }
            ToInput::Typed {
                modifiers,
                keys,
                ages,
            } => {
                out.extend_from_slice(&[if ages.is_some() { 7 } else { 6 }, *modifiers]);
                out.extend_from_slice(keys);
                out.extend_from_slice(ages.as_ref().map_or(&[], |a| a));
            }
            ToInput::Mouse {
                buttons,
                x,
                y,
                wheel,
            } => {
                out.extend_from_slice(&[2, *buttons]);
                out.extend_from_slice(&x.to_le_bytes());
                out.extend_from_slice(&y.to_le_bytes());
                out.extend_from_slice(&wheel.to_le_bytes());
            }
            ToInput::Move {
                buttons,
                dx,
                dy,
                wheel,
            } => {
                let [dx, dy, wheel] = [dx, dy, wheel].map(|v| v.to_le_bytes()[0]);
                out.extend_from_slice(&[5, *buttons, dx, dy, wheel]);
            }
            ToInput::Release => out.push(3),
            ToInput::Silent => out.push(8),
            ToInput::Press(p) => out.extend_from_slice(&[4, p.number()]),
            ToInput::Supply(s) => out.extend_from_slice(&[9, s.number()]),
        }
    }

    fn read(f: &mut Fields<'_>) -> Result<Self, Bad> {
        let m = match f.u8()? {
            1 => ToInput::Keyboard {
                modifiers: f.u8()?,
                keys: f.array()?,
            },
            kind @ (6 | 7) => ToInput::Typed {
                modifiers: f.u8()?,
                keys: f.array()?,
                ages: (kind == 7).then(|| f.array()).transpose()?,
            },
            2 => ToInput::Mouse {
                buttons: f.u8()?,
                x: f.u16()?,
                y: f.u16()?,
                wheel: f.i8()?,
            },
            3 => ToInput::Release,
            8 => ToInput::Silent,
            4 => ToInput::Press(Press::from_number(f.u8()?)?),
            9 => ToInput::Supply(SupplyAsk::from_number(f.u8()?)?),
            5 => ToInput::Move {
                buttons: f.u8()?,
                dx: f.i8()?,
                dy: f.i8()?,
                wheel: f.i8()?,
            },
            k => return Err(Bad::Kind(k)),
        };
        m.check()?;
        Ok(m)
    }
}

/// When the keys and mouse buttons that are down were last confirmed. A page repeats them every second, so silence means that nobody
/// is left to let go of them.
#[derive(Debug, Default)]
pub struct Held {
    keys: Option<Instant>,
    buttons: Option<Instant>,
}

impl Held {
    pub fn note(&mut self, event: &ToInput, now: Instant) {
        match event {
            ToInput::Keyboard { modifiers, keys }
            | ToInput::Typed {
                modifiers, keys, ..
            } => {
                let any = *modifiers != 0 || keys.iter().any(|k| *k != 0);
                self.keys = any.then_some(now);
            }
            ToInput::Mouse { buttons, .. } | ToInput::Move { buttons, .. } => {
                self.buttons = (*buttons != 0).then_some(now)
            }
            ToInput::Release | ToInput::Silent => *self = Held::default(),
            ToInput::Press(_) | ToInput::Supply(_) => {}
        }
    }

    /// `None` if nothing is down.
    pub fn since(&self) -> Option<Instant> {
        [self.keys, self.buttons].into_iter().flatten().min()
    }
}

/// Lets go of keys before the computer repeats them, unless a page says that they are really held. A computer repeats a key that is down for
/// a quarter of a second, and when the message that it is up comes late, because the network or the web role is busy, that would type a
/// letter many times.
///
/// After a long silence of the page nothing at all stays down. When the page can be heard again, it first says what it said before, and that is old:
/// a button of the mouse counts again only after it was up, because what somebody dragged has been dropped.
#[derive(Debug, Default)]
pub struct Grip {
    modifiers: u8,
    /// What the page says is down.
    keys: Vec<Key>,
    /// When a page last said that keys are down.
    said: Option<Instant>,
    /// The mouse buttons that the page says are down.
    buttons: u8,
    /// Those of them that we have let go of.
    lost: u8,
}

#[derive(Debug)]
struct Key {
    code: u8,
    /// When the computer heard that it is down.
    at: Instant,
    /// How long it was down when the page last spoke of it, in steps of [`Grip::STEP`].
    age: u8,
    /// We have let go of it, although the page says that it is down.
    gone: bool,
    /// Since when the page says that again.
    back: Option<Instant>,
}

impl Grip {
    /// For a key that is really held: how long the page may be silent. Less than the shortest time after which computers repeat a key,
    /// 250 ms, and as many reports of the page as possible.
    const PATIENCE: Duration = Duration::from_millis(180);
    /// After a pause what waited comes all at once, also that the key is up. Only a key that is still down after this time is really held.
    const SURE: Duration = Duration::from_millis(150);
    /// The unit of an age, in milliseconds.
    const STEP: u8 = 4;
    /// A key of this age is really held. The page sends a report just then, and there are still 50 ms until we let go of it.
    const HELD: u8 = 180 / Self::STEP;
    /// A key that we have let go of comes back from this age on: with their own keyboard, some computers would repeat it now.
    const REPEATS: u8 = 252 / Self::STEP;
    /// Here every computer would repeat it, so it comes back even when the message that it is up may be the next one. On a network with many
    /// pauses it would never come back otherwise.
    const LONG: u8 = (600 / Self::STEP as u16) as u8;

    /// What the computer shall hear of an event.
    pub fn pass(&mut self, mut m: ToInput, now: Instant) -> ToInput {
        let (modifiers, keys, ages) = match &mut m {
            ToInput::Typed {
                modifiers,
                keys,
                ages,
            } => (*modifiers, *keys, *ages),
            // A program does not say it again.
            ToInput::Keyboard { .. } => {
                self.keys.clear();
                return m;
            }
            ToInput::Mouse { buttons, .. } | ToInput::Move { buttons, .. } => {
                self.lost &= *buttons;
                self.buttons = *buttons;
                *buttons &= !self.lost;
                return m;
            }
            ToInput::Release => {
                *self = Grip::default();
                return m;
            }
            ToInput::Silent => {
                for k in &mut self.keys {
                    (k.gone, k.back) = (true, None);
                }
                self.lost = self.buttons;
                return ToInput::Release;
            }
            ToInput::Press(_) | ToInput::Supply(_) => return m,
        };
        // An older page does not say it. Then its silence is all that counts.
        let ages = ages.unwrap_or([Self::REPEATS; 6]);
        self.modifiers = modifiers;
        self.said = Some(now);
        self.keys.retain(|k| keys.contains(&k.code));
        for (code, age) in keys.into_iter().zip(ages).filter(|(k, _)| *k != 0) {
            let Some(k) = self.keys.iter_mut().find(|k| k.code == code) else {
                self.keys.push(Key {
                    code,
                    at: now,
                    age,
                    gone: false,
                    back: None,
                });
                continue;
            };
            k.age = k.age.max(age);
            if k.gone {
                let sure = now >= *k.back.get_or_insert(now) + Self::SURE;
                if k.age >= Self::LONG || (sure && k.age >= Self::REPEATS) {
                    (k.gone, k.back) = (false, None);
                }
            }
        }
        self.down()
    }

    fn down(&self) -> ToInput {
        let mut keys = [0; 6];
        let down = self.keys.iter().filter(|k| !k.gone);
        keys.iter_mut().zip(down).for_each(|(to, k)| *to = k.code);
        ToInput::Keyboard {
            modifiers: self.modifiers,
            keys,
        }
    }

    /// When a key goes up, or no longer counts as said again, if the page says nothing until then.
    fn end(&self, k: &Key) -> Option<Instant> {
        if k.gone && k.back.is_none() {
            None
        } else if k.gone || k.age >= Self::HELD {
            self.said.map(|t| t + Self::PATIENCE)
        } else {
            // A little longer for a key that was down for long already, because the report that it is really held must be on its way.
            let time = (u64::from(k.age) * u64::from(Self::STEP) + 100).clamp(200, 230);
            Some(k.at + Duration::from_millis(time))
        }
    }

    /// When to call [`Grip::late`] again.
    pub fn next(&self) -> Option<Instant> {
        self.keys.iter().filter_map(|k| self.end(k)).min()
    }

    /// Keys that nobody confirmed in time are up. The others, such as Shift, do not repeat, and stay for longer.
    pub fn late(&mut self, now: Instant) -> Option<ToInput> {
        self.next().filter(|t| now >= *t)?;
        for i in 0..self.keys.len() {
            if self.end(&self.keys[i]).is_some_and(|t| now >= t) {
                (self.keys[i].gone, self.keys[i].back) = (true, None);
            }
        }
        Some(self.down())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::power::{AfterCut, Busy, Computer, FromInput, Locks, PowerState, SupplyState, Usb};
    use crate::random::Random;

    fn read(bytes: &[u8]) -> Result<ToInput, Bad> {
        let mut f = Fields(bytes);
        let m = ToInput::read(&mut f)?;
        f.end()?;
        Ok(m)
    }

    /// With a page up to 0.1.0-rc.6, which may still be open after an update.
    #[test]
    fn a_key_that_nobody_confirms_is_let_go() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let typed = |modifiers, a, b| ToInput::Typed {
            modifiers,
            keys: [a, b, 0, 0, 0, 0],
            ages: None,
        };
        let sent = |modifiers, a, b| ToInput::Keyboard {
            modifiers,
            keys: [a, b, 0, 0, 0, 0],
        };
        let mut g = Grip::default();
        // Held for long, and confirmed.
        for ms in (0..1000).step_by(50) {
            assert_eq!(g.late(at(ms)), None);
            assert_eq!(g.pass(typed(2, 4, 0), at(ms)), sent(2, 4, 0));
        }
        // Then nothing comes. The computer must hear it before it repeats the key; Shift stays.
        assert_eq!(g.next(), Some(at(950 + 180)));
        assert_eq!(g.late(at(1129)), None);
        assert_eq!(g.late(at(1130)), Some(sent(2, 0, 0)));
        assert_eq!((g.late(at(5000)), g.next()), (None, None));
        // What waited comes at once: the key is still down, another one too, all up. The first one is not typed again.
        assert_eq!(g.pass(typed(2, 4, 0), at(1500)), sent(2, 0, 0));
        assert_eq!(g.pass(typed(2, 4, 5), at(1501)), sent(2, 5, 0));
        assert_eq!(g.pass(typed(0, 0, 0), at(1502)), sent(0, 0, 0));
        assert_eq!(g.next(), None);
        // The next press counts.
        assert_eq!(g.pass(typed(0, 4, 0), at(1600)), sent(0, 4, 0));
        assert_eq!(g.late(at(1800)), Some(sent(0, 0, 0)));
        // Whoever really holds it gets it back.
        for ms in [2000, 2050, 2100, 2149] {
            assert_eq!(g.pass(typed(0, 4, 0), at(ms)), sent(0, 0, 0));
        }
        assert_eq!(g.pass(typed(0, 4, 0), at(2150)), sent(0, 4, 0));
        // A second pause.
        assert_eq!(g.late(at(2330)), Some(sent(0, 0, 0)));
        assert_eq!(g.pass(typed(0, 4, 0), at(2400)), sent(0, 0, 0));
        assert_eq!(g.late(at(2580)), Some(sent(0, 0, 0)));
        assert_eq!(g.pass(typed(0, 4, 0), at(2600)), sent(0, 0, 0));
        // Programs hold keys without saying it again, and a mouse changes nothing.
        g.pass(ToInput::Release, at(3000));
        assert_eq!(g.pass(sent(0, 4, 0), at(3000)), sent(0, 4, 0));
        assert_eq!(g.next(), None);
        g.pass(typed(0, 5, 0), at(3100));
        let mouse = ToInput::Move {
            buttons: 1,
            dx: 1,
            dy: 0,
            wheel: 0,
        };
        assert_eq!(g.pass(mouse, at(3200)), mouse);
        assert_eq!(g.next(), Some(at(3280)));
    }

    const A: u8 = 4;

    /// What the page sends for these keys, as in page/input.js: at each change, 50 ms after the last report, and when a key is 185 ms old.
    fn reports(taps: &[(u64, u64)]) -> Vec<(u64, ToInput)> {
        let code = |i: usize| A + (i % 20) as u8;
        let end = taps.iter().map(|t| t.1).max().unwrap();
        let (mut all, mut due) = (Vec::new(), None);
        for t in 0..=end {
            let changes = taps.iter().any(|(from, to)| t == *from || t == *to);
            if !changes && due != Some(t) {
                continue;
            }
            let mut down: Vec<_> = (0..taps.len())
                .filter(|i| (taps[*i].0..taps[*i].1).contains(&t))
                .collect();
            down.sort_by_key(|i| taps[*i].0);
            let (mut keys, mut ages) = ([0; 6], [0; 6]);
            due = None;
            for (place, i) in down.iter().enumerate() {
                let age = t - taps[*i].0;
                (keys[place], ages[place]) = (code(*i), (age / 4).min(255) as u8);
                let next = if age < 185 { t + 185 - age } else { t + 50 };
                due = Some(due.unwrap_or(t + 50).min(next));
            }
            let ages = Some(ages);
            all.push((
                t,
                ToInput::Typed {
                    modifiers: 0,
                    keys,
                    ages,
                },
            ));
        }
        all
    }

    /// When each key was down on the computer, if the reports arrive at these times.
    fn computer(reports: &[(u64, ToInput)], lag: &mut dyn FnMut() -> u64) -> Vec<(u8, u64, u64)> {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut g = Grip::default();
        // The keys in the order in which they went down.
        let (mut down, mut all) = (Vec::<(u8, usize)>::new(), Vec::<(u8, u64, u64)>::new());
        let mut hears = |m: ToInput, t: u64| {
            let ToInput::Keyboard { keys, .. } = m else {
                panic!("{m:?}")
            };
            down.retain(|(k, place)| {
                all[*place].2 = t;
                keys.contains(k)
            });
            for k in keys.into_iter().filter(|k| *k != 0) {
                if !down.iter().any(|(d, _)| *d == k) {
                    down.push((k, all.len()));
                    all.push((k, t, t));
                }
            }
        };
        let mut waiting = reports.iter().peekable();
        loop {
            let late = g.next().map(|t| (t - start).as_millis() as u64 + lag());
            match (waiting.peek(), late) {
                (Some((t, _)), late) if late.is_none_or(|l| *t <= l) => {
                    let (t, m) = waiting.next().unwrap();
                    hears(g.pass(*m, at(*t)), *t);
                }
                (_, Some(t)) => {
                    if let Some(m) = g.late(at(t)) {
                        hears(m, t);
                    }
                }
                (_, None) => break,
            }
        }
        assert!(down.is_empty(), "still down: {down:?}");
        all
    }

    /// Each report has its own delay, and none overtakes another one.
    fn delayed(reports: &mut [(u64, ToInput)], delay: &mut dyn FnMut() -> u64) {
        let mut last = 0;
        for (t, _) in reports {
            last = last.max(*t + delay());
            *t = last;
        }
    }

    #[test]
    fn a_late_confirmation_does_not_repeat_a_letter() {
        // Down at once, the confirmation 120 ms late, up 260 ms late.
        let mut all = reports(&[(0, 80)]);
        assert_eq!(all.iter().map(|r| r.0).collect::<Vec<_>>(), [0, 50, 80]);
        (all[1].0, all[2].0) = (170, 340);
        assert_eq!(computer(&all, &mut || 0), [(A, 0, 200)]);
        // The oldest confirmation that proves nothing, at the last moment.
        let mut all = reports(&[(0, 179)]);
        all.last_mut().unwrap().0 = 600;
        assert_eq!(computer(&all, &mut || 0), [(A, 0, 230)]);
        // Each key has its own time: that the first one is held says nothing about the second one.
        let mut all = reports(&[(0, 1000), (400, 480)]);
        all.iter_mut()
            .filter(|r| (480..700).contains(&r.0))
            .for_each(|r| r.0 = 700);
        assert_eq!(computer(&all, &mut || 0)[1], (A + 1, 400, 600));
    }

    #[test]
    fn typing_over_a_bad_network_loses_and_repeats_nothing() {
        for (seed, worst) in (0..3000).zip([400, 400, 150, 40, 2000].into_iter().cycle()) {
            let mut random = Random::new(seed);
            let mut taps = Vec::new();
            let mut t = 0;
            for _ in 0..40 {
                taps.push((t, t + 30 + random.below(91)));
                // Fast typing: the next key often comes before this one is up.
                t += 25 + random.below(150);
            }
            let mut all = reports(&taps);
            // Mostly quick, as Wi-Fi is, or bad all the time.
            let mostly = seed % 2 == 0;
            let mut delay = Random::new(seed + 10_000);
            delayed(&mut all, &mut || {
                if mostly && delay.below(4) != 0 {
                    2
                } else {
                    2 + delay.below(worst)
                }
            });
            let mut lag = Random::new(seed + 20_000);
            let got = computer(&all, &mut || lag.below(10));
            let letters: Vec<_> = got.iter().map(|k| k.0).collect();
            let wanted: Vec<_> = (0..40).map(|i| A + (i % 20) as u8).collect();
            assert_eq!(letters, wanted, "seed {seed}");
            for (k, from, to) in got {
                assert!(to - from < 250, "seed {seed}: {k} from {from} to {to}");
            }
        }
    }

    #[test]
    fn a_key_that_is_really_held_repeats() {
        // On a good network nobody notices anything: down once, for as long as it is held. Also with other keys at any time.
        for seed in 0..500 {
            let mut random = Random::new(seed);
            let second = random.below(700);
            let taps = [(0, 1000), (second, second + 1000)];
            let mut all = reports(&taps[..1 + (seed % 2) as usize]);
            delayed(&mut all, &mut || 2 + random.below(45));
            let got = computer(&all, &mut || 0);
            assert_eq!(got.len(), 1 + (seed % 2) as usize, "seed {seed}: {got:?}");
            assert!(got.iter().all(|k| k.2 - k.1 > 950), "seed {seed}: {got:?}");
        }
        // On a bad one it still repeats, with pauses.
        for seed in 0..500 {
            let mut random = Random::new(seed);
            let mut all = reports(&[(0, 1000)]);
            delayed(&mut all, &mut || 2 + random.below(399));
            let got = computer(&all, &mut || 0);
            let repeats = got.len() > 1 || got[0].2 - got[0].1 >= 250;
            assert!(repeats, "seed {seed}: {got:?}");
        }
        // After a pause everything comes at once, also that the key is up. Held for so long, it must have been typed again.
        let mut all = reports(&[(0, 1000)]);
        all.iter_mut().skip(1).for_each(|r| r.0 = 1500);
        assert_eq!(computer(&all, &mut || 0), [(A, 0, 200), (A, 1500, 1500)]);
        // But not after 400 ms, because many computers wait for longer.
        let mut all = reports(&[(0, 400)]);
        all.iter_mut().skip(1).for_each(|r| r.0 = 900);
        assert_eq!(computer(&all, &mut || 0), [(A, 0, 200)]);
    }

    #[test]
    fn after_a_long_silence_nothing_comes_back_by_itself() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let typed = |k, age| ToInput::Typed {
            modifiers: 2,
            keys: [k, 0, 0, 0, 0, 0],
            ages: Some([age; 6]),
        };
        let sent = |k| ToInput::Keyboard {
            modifiers: 2,
            keys: [k, 0, 0, 0, 0, 0],
        };
        let mouse = |buttons| ToInput::Mouse {
            buttons,
            x: 1,
            y: 1,
            wheel: 0,
        };
        let step = |buttons| ToInput::Move {
            buttons,
            dx: 1,
            dy: 1,
            wheel: 0,
        };
        let mut g = Grip::default();
        assert_eq!(g.pass(typed(A, 0), at(0)), sent(A));
        assert_eq!(g.pass(mouse(1), at(0)), mouse(1));
        assert_eq!(g.late(at(200)), Some(sent(0)));
        assert_eq!(g.pass(ToInput::Silent, at(3000)), ToInput::Release);
        assert_eq!(g.next(), None);
        // The rest of a short touch, and of a click.
        assert_eq!(g.pass(typed(A, 12), at(4000)), sent(0));
        assert_eq!(g.pass(typed(0, 0), at(4000)), sent(0));
        assert_eq!(g.pass(mouse(1), at(4000)), mouse(0));
        // Another button is new, and so is the next click.
        assert_eq!(g.pass(step(3), at(4001)), step(2));
        assert_eq!(g.pass(step(2), at(4002)), step(2));
        assert_eq!(g.pass(step(3), at(4003)), step(3));
        assert_eq!(g.pass(typed(A, 0), at(4100)), sent(A));
        // Somebody else has control now, or the page let go itself: what comes then is new.
        g.pass(ToInput::Silent, at(8000));
        g.pass(ToInput::Release, at(8001));
        assert_eq!(g.pass(typed(A, 0), at(8002)), sent(A));
        assert_eq!(g.pass(mouse(1), at(8002)), mouse(1));
    }

    #[test]
    fn what_a_page_says_about_time_is_not_trusted_too_far() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let typed = |age| ToInput::Typed {
            modifiers: 2,
            keys: [A, 0, 0, 0, 0, 0],
            ages: Some([age; 6]),
        };
        let sent = |k| ToInput::Keyboard {
            modifiers: 2,
            keys: [k, 0, 0, 0, 0, 0],
        };
        // At once when it is very old.
        let mut g = Grip::default();
        assert_eq!(g.pass(typed(0), at(0)), sent(A));
        assert_eq!(g.late(at(200)), Some(sent(0)));
        assert_eq!(g.pass(typed(149), at(500)), sent(0));
        assert_eq!(g.pass(typed(150), at(501)), sent(A));
        // Even the largest number needs a page that goes on.
        let mut g = Grip::default();
        assert_eq!(g.pass(typed(255), at(0)), sent(A));
        assert_eq!(g.late(at(180)), Some(sent(0)));
        // A clock that stands still proves nothing, and Shift stays.
        let mut g = Grip::default();
        for t in (0..200).step_by(50) {
            assert_eq!(g.pass(typed(0), at(t)), sent(A));
        }
        assert_eq!(g.late(at(200)), Some(sent(0)));
        for t in (200..2000).step_by(50) {
            assert_eq!(g.pass(typed(0), at(t)), sent(0));
            assert_eq!(g.late(at(t)), None);
        }
        // One that goes back does not take away what was proved.
        let mut g = Grip::default();
        for (t, age) in [(0, 0), (185, 46), (300, 3), (450, 0)] {
            assert_eq!(g.pass(typed(age), at(t)), sent(A));
            assert_eq!(g.late(at(t)), None);
        }
        // Whoever really holds it gets it back: 150 ms after the first word, and old enough.
        let mut g = Grip::default();
        assert_eq!(g.pass(typed(0), at(0)), sent(A));
        assert_eq!(g.late(at(200)), Some(sent(0)));
        for (t, age, k) in [(210, 25, 0), (300, 62, 0), (360, 62, 0), (361, 63, A)] {
            assert_eq!(g.pass(typed(age), at(t)), sent(k), "at {t}");
        }
    }

    #[test]
    fn bad_values_are_refused() {
        assert_eq!(read(&[6, 0, 4, 4, 0, 0, 0, 0]), Err(Bad::Value("key")));
        assert_eq!(
            read(&[6, 1, 4, 0, 0, 0, 0, 0]),
            Ok(ToInput::Typed {
                modifiers: 1,
                keys: [4, 0, 0, 0, 0, 0],
                ages: None
            })
        );
        assert_eq!(
            read(&[7, 1, 4, 0, 0, 0, 0, 0, 255, 0, 0, 0, 0, 0]),
            Ok(ToInput::Typed {
                modifiers: 1,
                keys: [4, 0, 0, 0, 0, 0],
                ages: Some([255, 0, 0, 0, 0, 0])
            })
        );
        assert_eq!(read(&[7, 1, 4, 0, 0, 0, 0, 0]), Err(Bad::Short));
        assert_eq!(read(&[6, 1, 4, 0, 0, 0, 0, 0, 9]), Err(Bad::Long));
        // A modifier, an error code and a duplicate in the key list.
        assert_eq!(read(&[1, 0, 0xe0, 0, 0, 0, 0, 0]), Err(Bad::Value("key")));
        assert_eq!(read(&[1, 0, 1, 0, 0, 0, 0, 0]), Err(Bad::Value("key")));
        assert_eq!(read(&[1, 0, 4, 4, 0, 0, 0, 0]), Err(Bad::Value("key")));
        assert_eq!(read(&[2, 0x20, 0, 0, 0, 0, 0]), Err(Bad::Value("button")));
        assert_eq!(
            read(&[2, 0, 0, 0x80, 0, 0, 0]),
            Err(Bad::Value("mouse position"))
        );
        assert_eq!(read(&[2, 0, 0, 0, 0, 0, 0x80]), Err(Bad::Value("wheel")));
        assert_eq!(read(&[1, 0]), Err(Bad::Short));
        assert_eq!(read(&[3, 0]), Err(Bad::Long));
        assert_eq!(read(&[4, 0]), Err(Bad::Value("press")));
        assert_eq!(read(&[4, 4]), Err(Bad::Value("press")));
        assert_eq!(read(&[4, 1]), Ok(ToInput::Press(Press::Short)));
        assert_eq!(read(&[9, 5]), Err(Bad::Value("supply")));
        assert_eq!(
            read(&[9, 4]),
            Ok(ToInput::Supply(SupplyAsk::AfterCut(AfterCut::Same)))
        );
        assert_eq!(read(&[10]), Err(Bad::Kind(10)));
        assert_eq!(read(&[]), Err(Bad::Short));
    }

    fn survives<M: Message + PartialEq + std::fmt::Debug>(kinds: u64) {
        let mut random = Random::new(kinds);
        let mut good = 0;
        for _ in 0..300_000 {
            let bytes = random.nearly(kinds, M::MAX as u64 + 2);
            let mut f = Fields(&bytes);
            let Ok(m) = M::read(&mut f) else { continue };
            if f.end().is_err() {
                continue;
            }
            // Whatever is accepted means exactly one thing.
            let mut again = Vec::new();
            m.write(&mut again);
            assert_eq!(again, bytes, "{m:?}");
            assert!(again.len() <= M::MAX);
            good += 1;
        }
        assert!(good > 1000, "only {good} got through, so this shows little");
    }

    #[test]
    fn random_bytes_do_no_harm() {
        survives::<ToInput>(10);
        survives::<FromInput>(7);
        let mut random = Random::new(3);
        for _ in 0..300_000 {
            let bytes = random.nearly(5, 10);
            if let Ok(ToInput::Mouse { buttons, x, y, .. }) = read(&bytes) {
                assert!(buttons <= BUTTONS && x <= MOUSE_MAX && y <= MOUSE_MAX);
            }
            if let Ok(ToInput::Keyboard { keys, .. }) = read(&bytes) {
                assert!(keys.iter().all(|k| *k == 0 || KEYS.contains(k)));
            }
        }
    }

    #[test]
    fn the_state_of_power_and_usb_survives_the_way() {
        let mut all = vec![FromInput::Power(None), FromInput::Usb(None)];
        for usb in [Usb::Unplugged, Usb::Asleep, Usb::Ready, Usb::Quiet] {
            all.push(FromInput::Usb(Some(usb)));
        }
        all.push(FromInput::Locks(None));
        all.push(FromInput::Supply(None));
        for after_cut in AfterCut::ALL.map(Some).into_iter().chain([None]) {
            all.push(FromInput::Supply(Some(SupplyState {
                on: after_cut.map(|a| a == AfterCut::On),
                millivolts: 12_034,
                milliamps: -12,
                milliwatts: i32::MIN,
                after_cut,
            })));
        }
        all.extend((0..8).map(|b| FromInput::Locks(Some(Locks::from_lights(b)))));
        for computer in [
            Computer::Unknown,
            Computer::On,
            Computer::Off,
            Computer::Blinking,
        ] {
            let pressing = Press::ALL.map(Busy::Pressing);
            for busy in pressing.into_iter().chain([Busy::No, Busy::Waiting]) {
                for (power, reset) in [(true, true), (true, false), (false, true), (false, false)] {
                    all.push(FromInput::Power(Some(PowerState {
                        computer,
                        busy,
                        power,
                        reset,
                    })));
                }
            }
        }
        for m in all {
            let mut out = Vec::new();
            m.write(&mut out);
            assert_eq!(FromInput::read(&mut Fields(&out)), Ok(m));
        }
    }

    #[test]
    fn moving_the_mouse_does_not_hide_a_held_key() {
        let t = Instant::now();
        let later = t + std::time::Duration::from_secs(1);
        let mouse = |buttons| ToInput::Mouse {
            buttons,
            x: 0,
            y: 0,
            wheel: 0,
        };
        let key = |k| ToInput::Keyboard {
            modifiers: 0,
            keys: [k, 0, 0, 0, 0, 0],
        };
        let mut h = Held::default();
        h.note(&key(4), t);
        h.note(&mouse(0), later);
        assert_eq!(h.since(), Some(t));
        h.note(&mouse(1), later);
        h.note(&key(0), later);
        assert_eq!(h.since(), Some(later));
        h.note(&ToInput::Release, later);
        assert_eq!(h.since(), None);
    }
}
