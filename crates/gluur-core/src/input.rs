//! Keyboard, mouse and power buttons, from the web role to the input role.

use std::time::Instant;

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
            ToInput::Keyboard { keys, .. } => {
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
            1 => {
                let modifiers = f.u8()?;
                let mut keys = [0; 6];
                keys.copy_from_slice(f.take(6)?);
                ToInput::Keyboard { modifiers, keys }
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
            ToInput::Keyboard { modifiers, keys } => {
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
    fn bad_values_are_refused() {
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
