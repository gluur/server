//! Keyboard, mouse and power buttons, from the web role to the input role.

use std::time::{Duration, Instant};

use crate::link::Message;
use crate::power::Press;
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
    Typed { modifiers: u8, keys: [u8; 6] },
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
    /// Press the power or reset button. The input role decides whether it may, and for how long.
    Press(Press),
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
            ToInput::Release | ToInput::Press(_) => {}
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
            ToInput::Typed { modifiers, keys } => {
                out.extend_from_slice(&[6, *modifiers]);
                out.extend_from_slice(keys);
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
            ToInput::Press(p) => out.extend_from_slice(&[4, p.number()]),
        }
    }

    fn read(f: &mut Fields<'_>) -> Result<Self, Bad> {
        let m = match f.u8()? {
            kind @ (1 | 6) => {
                let modifiers = f.u8()?;
                let mut keys = [0; 6];
                keys.copy_from_slice(f.take(6)?);
                if kind == 1 {
                    ToInput::Keyboard { modifiers, keys }
                } else {
                    ToInput::Typed { modifiers, keys }
                }
            }
            2 => ToInput::Mouse {
                buttons: f.u8()?,
                x: f.u16()?,
                y: f.u16()?,
                wheel: f.i8()?,
            },
            3 => ToInput::Release,
            4 => ToInput::Press(Press::from_number(f.u8()?)?),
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
            ToInput::Keyboard { modifiers, keys } | ToInput::Typed { modifiers, keys } => {
                let any = *modifiers != 0 || keys.iter().any(|k| *k != 0);
                self.keys = any.then_some(now);
            }
            ToInput::Mouse { buttons, .. } | ToInput::Move { buttons, .. } => {
                self.buttons = (*buttons != 0).then_some(now)
            }
            ToInput::Release => *self = Held::default(),
            ToInput::Press(_) => {}
        }
    }

    /// `None` if nothing is down.
    pub fn since(&self) -> Option<Instant> {
        [self.keys, self.buttons].into_iter().flatten().min()
    }
}

/// Lets go of keys that a page does not confirm any more. A computer repeats a key that is down for a quarter of a second, and when the
/// message that it is up comes late, because the network or the web role is busy, that would type a letter many times.
#[derive(Debug, Default)]
pub struct Grip {
    modifiers: u8,
    /// What the page says is down.
    keys: Vec<u8>,
    /// When a page last said that keys are down. `None`: nothing to watch.
    said: Option<Instant>,
    /// What the page says, and we have let go of.
    lapsed: Vec<u8>,
    /// Since when it says that again.
    back: Option<Instant>,
}

impl Grip {
    /// Less than the shortest time after which computers repeat a key, 250 ms, and as many reports of the page as possible.
    const PATIENCE: Duration = Duration::from_millis(180);
    /// After a pause what waited comes all at once, also that the key is up. Only a key that is still down after this time is really held.
    const SURE: Duration = Duration::from_millis(150);

    /// What the computer shall hear of an event.
    pub fn pass(&mut self, m: ToInput, now: Instant) -> ToInput {
        let ToInput::Typed { modifiers, keys } = m else {
            // Only these say something about keys.
            if matches!(m, ToInput::Keyboard { .. } | ToInput::Release) {
                *self = Grip::default();
            }
            return m;
        };
        self.modifiers = modifiers;
        self.said = keys.iter().any(|k| *k != 0).then_some(now);
        self.lapsed.retain(|k| keys.contains(k));
        if self.lapsed.is_empty() {
            self.back = None;
        } else if now >= *self.back.get_or_insert(now) + Self::SURE {
            self.lapsed.clear();
            self.back = None;
        }
        let mut left = [0; 6];
        let down = keys.into_iter().filter(|k| *k != 0);
        let down = down.filter(|k| !self.lapsed.contains(k));
        left.iter_mut().zip(down).for_each(|(to, k)| *to = k);
        self.keys = keys.into_iter().filter(|k| *k != 0).collect();
        ToInput::Keyboard {
            modifiers,
            keys: left,
        }
    }

    /// When to call [`Grip::late`] again.
    pub fn next(&self) -> Option<Instant> {
        self.said.map(|t| t + Self::PATIENCE)
    }

    /// If the page is silent: all keys are up. The others, such as Shift, do not repeat, and stay for longer.
    pub fn late(&mut self, now: Instant) -> Option<ToInput> {
        self.next().filter(|t| now >= *t)?;
        self.said = None;
        self.back = None;
        self.lapsed.clone_from(&self.keys);
        Some(ToInput::Keyboard {
            modifiers: self.modifiers,
            keys: [0; 6],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::power::{Busy, Computer, FromInput, Locks, PowerState, Usb};
    use crate::random::Random;

    fn read(bytes: &[u8]) -> Result<ToInput, Bad> {
        let mut f = Fields(bytes);
        let m = ToInput::read(&mut f)?;
        f.end()?;
        Ok(m)
    }

    #[test]
    fn a_key_that_nobody_confirms_is_let_go() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let typed = |modifiers, a, b| ToInput::Typed {
            modifiers,
            keys: [a, b, 0, 0, 0, 0],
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

    #[test]
    fn bad_values_are_refused() {
        assert_eq!(read(&[6, 0, 4, 4, 0, 0, 0, 0]), Err(Bad::Value("key")));
        assert_eq!(
            read(&[6, 1, 4, 0, 0, 0, 0, 0]),
            Ok(ToInput::Typed {
                modifiers: 1,
                keys: [4, 0, 0, 0, 0, 0]
            })
        );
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
        assert_eq!(read(&[9]), Err(Bad::Kind(9)));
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
        survives::<ToInput>(4);
        survives::<FromInput>(4);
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
        for usb in [Usb::Unplugged, Usb::Asleep, Usb::Ready] {
            all.push(FromInput::Usb(Some(usb)));
        }
        all.push(FromInput::Locks(None));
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
