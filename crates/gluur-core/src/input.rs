//! Keyboard and mouse, from the web role to the input role.

use crate::link::Message;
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
    /// Let go of all keys and buttons.
    Release,
}

impl ToInput {
    /// True if some key or button is held after this message.
    pub fn holds(&self) -> bool {
        match self {
            ToInput::Keyboard { modifiers, keys } => {
                *modifiers != 0 || keys.iter().any(|k| *k != 0)
            }
            ToInput::Mouse { buttons, .. } => *buttons != 0,
            ToInput::Release => false,
        }
    }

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
            ToInput::Release => {}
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
            ToInput::Release => out.push(3),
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
            k => return Err(Bad::Kind(k)),
        };
        m.check()?;
        Ok(m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(read(&[9]), Err(Bad::Kind(9)));
        assert_eq!(read(&[]), Err(Bad::Short));
    }
}
