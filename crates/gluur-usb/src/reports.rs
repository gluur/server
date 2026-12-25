//! The reports, and the descriptors that explain them to the computer. USB HID 1.11 and the HID Usage Tables.

/// The keyboard of the boot protocol, HID 1.11, appendix B.1: modifiers, a constant byte, six keys; five lights come back.
pub const KEYBOARD: &[u8] = &[
    0x05, 0x01, // usage page: generic desktop
    0x09, 0x06, // usage: keyboard
    0xa1, 0x01, // collection: application
    0x05, 0x07, //   usage page: keyboard
    0x19, 0xe0, 0x29, 0xe7, //   usages: left Ctrl to right GUI
    0x15, 0x00, 0x25, 0x01, //   values 0 to 1
    0x75, 0x01, 0x95, 0x08, //   8 fields of 1 bit
    0x81, 0x02, //   input: variable
    0x75, 0x08, 0x95, 0x01, //   1 field of 8 bits
    0x81, 0x01, //   input: constant
    0x05, 0x08, //   usage page: lights
    0x19, 0x01, 0x29, 0x05, //   usages: Num Lock to Kana
    0x75, 0x01, 0x95, 0x05, //   5 fields of 1 bit
    0x91, 0x02, //   output: variable
    0x75, 0x03, 0x95, 0x01, //   1 field of 3 bits
    0x91, 0x01, //   output: constant
    0x05, 0x07, //   usage page: keyboard
    0x19, 0x00, 0x2a, 0xff, 0x00, //   usages 0 to 255
    0x15, 0x00, 0x26, 0xff, 0x00, //   values 0 to 255
    0x75, 0x08, 0x95, 0x06, //   6 fields of 8 bits
    0x81, 0x00, //   input: array
    0xc0,
];

/// Like the mouse of the boot protocol, appendix B.2, and a wheel: buttons, X, Y, wheel.
pub const RELATIVE: &[u8] = &[
    0x05, 0x01, 0x09, 0x02, // generic desktop, mouse
    0xa1, 0x01, 0x09, 0x01, 0xa1, 0x00, // application, pointer, physical
    0x05, 0x09, 0x19, 0x01, 0x29, 0x05, // buttons 1 to 5
    0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x05, 0x81, 0x02, // 5 fields of 1 bit
    0x75, 0x03, 0x95, 0x01, 0x81, 0x01, // 3 constant bits
    0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x09, 0x38, // X, Y, wheel
    0x15, 0x81, 0x25, 0x7f, 0x75, 0x08, 0x95, 0x03, // 3 fields of 8 bits, -127 to 127
    0x81, 0x06, // input: variable, relative
    0xc0, 0xc0,
];

/// Buttons, X and Y as a place on the screen with 16 bits each, wheel.
pub const ABSOLUTE: &[u8] = &[
    0x05, 0x01, 0x09, 0x02, 0xa1, 0x01, 0x09, 0x01, 0xa1, 0x00, // as above
    0x05, 0x09, 0x19, 0x01, 0x29, 0x05, // buttons 1 to 5
    0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x05, 0x81, 0x02, //
    0x75, 0x03, 0x95, 0x01, 0x81, 0x01, //
    0x05, 0x01, 0x09, 0x30, 0x09, 0x31, // X, Y
    0x15, 0x00, 0x26, 0xff, 0x7f, 0x75, 0x10, 0x95, 0x02, // 2 fields of 16 bits, 0 to 32767
    0x81, 0x02, // input: variable, absolute
    0x09, 0x38, 0x15, 0x81, 0x25, 0x7f, 0x75, 0x08, 0x95, 0x01, // wheel, 8 bits
    0x81, 0x06, // input: variable, relative
    0xc0, 0xc0,
];

/// Something for the computer. Mice add up what was not sent yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Report {
    Keyboard {
        modifiers: u8,
        keys: [u8; 6],
    },
    Relative {
        buttons: u8,
        dx: i32,
        dy: i32,
        wheel: i32,
    },
    Absolute {
        buttons: u8,
        x: u16,
        y: u16,
        wheel: i32,
    },
}

/// The largest step that fits into one report.
fn step(v: i32) -> i32 {
    v.clamp(-127, 127)
}

impl Report {
    pub const NO_KEYS: Report = Report::Keyboard {
        modifiers: 0,
        keys: [0; 6],
    };
    pub const NO_MOVE: Report = Report::Relative {
        buttons: 0,
        dx: 0,
        dy: 0,
        wheel: 0,
    };
    /// In the middle of the screen, until something else is known.
    pub const NO_PLACE: Report = Report::Absolute {
        buttons: 0,
        x: 0x4000,
        y: 0x4000,
        wheel: 0,
    };

    /// Something is held down.
    pub fn holds(&self) -> bool {
        match self {
            Report::Keyboard { modifiers, keys } => *modifiers != 0 || *keys != [0; 6],
            Report::Relative { buttons, .. } | Report::Absolute { buttons, .. } => *buttons != 0,
        }
    }

    /// What is left when it was sent: the same state, without a movement.
    pub fn still(self) -> Report {
        match self {
            Report::Relative { buttons, .. } => Report::Relative {
                buttons,
                dx: 0,
                dy: 0,
                wheel: 0,
            },
            Report::Absolute { buttons, x, y, .. } => Report::Absolute {
                buttons,
                x,
                y,
                wheel: 0,
            },
            r => r,
        }
    }

    /// Nothing held down. The pointer stays where it is.
    pub fn released(self) -> Report {
        match self.still() {
            Report::Keyboard { .. } => Report::NO_KEYS,
            Report::Relative { .. } => Report::NO_MOVE,
            Report::Absolute { x, y, .. } => Report::Absolute {
                buttons: 0,
                x,
                y,
                wheel: 0,
            },
        }
    }

    /// Takes a later movement in, if no press or release of a button gets lost by that.
    pub fn join(&mut self, later: &Report) -> bool {
        match (self, later) {
            (
                Report::Relative {
                    buttons,
                    dx,
                    dy,
                    wheel,
                },
                Report::Relative {
                    buttons: b,
                    dx: x,
                    dy: y,
                    wheel: w,
                },
            ) if buttons == b => {
                *dx = dx.saturating_add(*x);
                *dy = dy.saturating_add(*y);
                *wheel = wheel.saturating_add(*w);
                true
            }
            (
                Report::Absolute {
                    buttons,
                    x,
                    y,
                    wheel,
                },
                Report::Absolute {
                    buttons: b,
                    x: x2,
                    y: y2,
                    wheel: w,
                },
            ) if buttons == b => {
                (*x, *y) = (*x2, *y2);
                *wheel = wheel.saturating_add(*w);
                true
            }
            _ => false,
        }
    }

    /// The bytes for the computer, and what did not fit into them.
    pub fn bytes(&self) -> (Vec<u8>, Option<Report>) {
        let byte = |v: i32| v.to_le_bytes()[0];
        match *self {
            Report::Keyboard { modifiers, keys } => {
                let mut b = vec![modifiers, 0];
                b.extend_from_slice(&keys);
                (b, None)
            }
            Report::Relative {
                buttons,
                dx,
                dy,
                wheel,
            } => {
                let now = [step(dx), step(dy), step(wheel)];
                let rest = [dx - now[0], dy - now[1], wheel - now[2]];
                let left = Report::Relative {
                    buttons,
                    dx: rest[0],
                    dy: rest[1],
                    wheel: rest[2],
                };
                let b = vec![buttons, byte(now[0]), byte(now[1]), byte(now[2])];
                (b, (rest != [0; 3]).then_some(left))
            }
            Report::Absolute {
                buttons,
                x,
                y,
                wheel,
            } => {
                let now = step(wheel);
                let left = Report::Absolute {
                    buttons,
                    x,
                    y,
                    wheel: wheel - now,
                };
                let ([a, b], [c, d]) = (x.to_le_bytes(), y.to_le_bytes());
                let b = vec![buttons, a, b, c, d, byte(now)];
                (b, (wheel != now).then_some(left))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Adds up the bits of all input fields, as a computer does. HID 1.11, 6.2.2.
    fn input_bytes(descriptor: &[u8]) -> u32 {
        let (mut at, mut size, mut count, mut bits, mut open) = (0, 0, 0, 0, 0);
        while at < descriptor.len() {
            let head = descriptor[at];
            let length = [0, 1, 2, 4][usize::from(head & 3)];
            let data = &descriptor[at + 1..at + 1 + length];
            let value = data.iter().rev().fold(0, |v, b| v << 8 | u32::from(*b));
            match head & 0xfc {
                0x74 => size = value,
                0x94 => count = value,
                0x80 => bits += size * count,
                0xa0 => open += 1,
                0xc0 => open -= 1,
                _ => {}
            }
            at += 1 + length;
        }
        assert_eq!(open, 0, "a collection is not closed");
        assert_eq!(bits % 8, 0);
        bits / 8
    }

    #[test]
    fn the_descriptors_fit_the_reports() {
        for (descriptor, report) in [
            (KEYBOARD, Report::NO_KEYS),
            (RELATIVE, Report::NO_MOVE),
            (ABSOLUTE, Report::NO_PLACE),
        ] {
            assert_eq!(input_bytes(descriptor) as usize, report.bytes().0.len());
        }
    }

    #[test]
    fn long_movements_are_split_and_short_ones_joined() {
        let mut r = Report::Relative {
            buttons: 1,
            dx: 300,
            dy: -5,
            wheel: 0,
        };
        let more = Report::Relative {
            buttons: 1,
            dx: 0,
            dy: -200,
            wheel: 1,
        };
        assert!(r.join(&more));
        assert!(!r.join(&Report::NO_MOVE), "a release must not get lost");
        let (mut sum, mut left) = ([0; 3], Some(r));
        while let Some(r) = left {
            let (b, rest) = r.bytes();
            assert_eq!(b[0], 1);
            for (s, b) in sum.iter_mut().zip(&b[1..]) {
                *s += i32::from(i8::from_le_bytes([*b]));
            }
            left = rest;
        }
        assert_eq!(sum, [300, -205, 1]);
    }
}
