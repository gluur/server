//! Names of keys and the letters of a US keyboard, for programs that type. The page has the same tables in `keys.js`.

use gluur_core::input::ToInput;

/// One key with the ones that are held meanwhile. A key of 0 means only those.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key {
    pub modifiers: u8,
    pub key: u8,
}

const SHIFT: u8 = 2;

const MODIFIERS: &[(&str, u8)] = &[
    ("ctrl", 1),
    ("control", 1),
    ("shift", SHIFT),
    ("alt", 4),
    ("option", 4),
    ("win", 8),
    ("cmd", 8),
    ("command", 8),
    ("super", 8),
    ("meta", 8),
    ("rightctrl", 16),
    ("rightshift", 32),
    ("altgr", 64),
    ("rightalt", 64),
    ("rightwin", 128),
];

const KEYS: &[(&str, u8)] = &[
    ("enter", 0x28),
    ("return", 0x28),
    ("esc", 0x29),
    ("escape", 0x29),
    ("backspace", 0x2a),
    ("tab", 0x2b),
    ("space", 0x2c),
    ("capslock", 0x39),
    ("printscreen", 0x46),
    ("scrolllock", 0x47),
    ("pause", 0x48),
    ("insert", 0x49),
    ("home", 0x4a),
    ("pageup", 0x4b),
    ("delete", 0x4c),
    ("del", 0x4c),
    ("end", 0x4d),
    ("pagedown", 0x4e),
    ("right", 0x4f),
    ("left", 0x50),
    ("down", 0x51),
    ("up", 0x52),
    ("numlock", 0x53),
    ("menu", 0x65),
];

/// The keys with signs, without and with Shift.
const SIGNS: [(char, char, u8); 21] = [
    ('1', '!', 0x1e),
    ('2', '@', 0x1f),
    ('3', '#', 0x20),
    ('4', '$', 0x21),
    ('5', '%', 0x22),
    ('6', '^', 0x23),
    ('7', '&', 0x24),
    ('8', '*', 0x25),
    ('9', '(', 0x26),
    ('0', ')', 0x27),
    ('-', '_', 0x2d),
    ('=', '+', 0x2e),
    ('[', '{', 0x2f),
    (']', '}', 0x30),
    ('\\', '|', 0x31),
    (';', ':', 0x33),
    ('\'', '"', 0x34),
    ('`', '~', 0x35),
    (',', '<', 0x36),
    ('.', '>', 0x37),
    ('/', '?', 0x38),
];

impl Key {
    pub const UP: ToInput = ToInput::Keyboard {
        modifiers: 0,
        keys: [0; 6],
    };

    pub fn down(self) -> ToInput {
        ToInput::Keyboard {
            modifiers: self.modifiers,
            keys: [self.key, 0, 0, 0, 0, 0],
        }
    }

    /// The key for a letter or sign, if a US keyboard has it.
    pub fn letter(c: char) -> Option<Key> {
        let key = |modifiers, key| Some(Key { modifiers, key });
        match c {
            'a'..='z' => key(0, 0x04 + (c as u8 - b'a')),
            'A'..='Z' => key(SHIFT, 0x04 + (c as u8 - b'A')),
            ' ' => key(0, 0x2c),
            '\n' => key(0, 0x28),
            '\t' => key(0, 0x2b),
            _ => SIGNS.iter().find_map(|(plain, shifted, k)| {
                if c == *plain {
                    key(0, *k)
                } else if c == *shifted {
                    key(SHIFT, *k)
                } else {
                    None
                }
            }),
        }
    }

    /// Such as `enter`, `ctrl+alt+delete`, `win` or `ctrl++`.
    pub fn named(text: &str) -> Option<Key> {
        let text = text.trim().to_lowercase();
        // The last plus can be the key itself.
        let (before, last) = match text.strip_suffix('+') {
            Some("") => (None, "+"),
            Some(rest) => (Some(rest.strip_suffix('+')?), "+"),
            None => match text.rsplit_once('+') {
                Some((before, last)) => (Some(before), last),
                None => (None, &*text),
            },
        };
        let mut modifiers = 0;
        let modifier = |name: &str| find(MODIFIERS, name.trim());
        for name in before.iter().flat_map(|b| b.split('+')) {
            modifiers |= modifier(name)?;
        }
        let last = last.trim();
        if let Some(m) = modifier(last) {
            return Some(Key {
                modifiers: modifiers | m,
                key: 0,
            });
        }
        let mut letters = last.chars();
        let key = match (letters.next(), letters.next()) {
            (Some(c), None) => Key::letter(c)?,
            _ => Key {
                modifiers: 0,
                key: find(KEYS, last).or_else(|| function(last))?,
            },
        };
        Some(Key {
            modifiers: modifiers | key.modifiers,
            ..key
        })
    }

    /// Only the ones that are held, such as `ctrl+shift`.
    pub fn held(text: &str) -> Option<u8> {
        Key::named(text).filter(|k| k.key == 0).map(|k| k.modifiers)
    }
}

fn find(table: &[(&str, u8)], name: &str) -> Option<u8> {
    table.iter().find(|(n, _)| *n == name).map(|(_, v)| *v)
}

/// F1 to F24.
fn function(name: &str) -> Option<u8> {
    let n: u8 = name
        .strip_prefix('f')
        .filter(|n| !n.starts_with(['+', '0']))?
        .parse()
        .ok()?;
    match n {
        1..=12 => Some(0x39 + n),
        13..=24 => Some(0x5b + n),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        for (text, modifiers, key) in [
            ("enter", 0, 0x28),
            ("Ctrl+Alt+Delete", 5, 0x4c),
            ("win", 8, 0),
            ("cmd + shift", 10, 0),
            ("ctrl+c", 1, 0x06),
            ("ctrl+shift+C", 3, 0x06),
            ("+", 2, 0x2e),
            ("ctrl++", 3, 0x2e),
            ("ctrl+-", 1, 0x2d),
            ("f1", 0, 0x3a),
            ("alt+F4", 4, 0x3d),
            ("f12", 0, 0x45),
            ("f13", 0, 0x68),
            ("f24", 0, 0x73),
            ("altgr+e", 64, 0x08),
            ("?", 2, 0x38),
        ] {
            assert_eq!(Key::named(text), Some(Key { modifiers, key }), "{text}");
        }
        for bad in [
            "", "ctrl+", "a+b", "enter+a", "f0", "f25", "f01", "f+1", "é", "ctrl alt", "++", "+a",
            "ctrl+++",
        ] {
            assert_eq!(Key::named(bad), None, "{bad}");
        }
        assert_eq!(Key::held("ctrl+shift"), Some(3));
        assert_eq!(Key::held("ctrl+a"), None);
    }

    #[test]
    fn every_sign_of_ascii_has_a_key() {
        let mut all: Vec<_> = (' '..='~').map(|c| Key::letter(c).unwrap()).collect();
        for k in &all {
            assert!(k.down().check().is_ok());
        }
        all.sort_by_key(|k| (k.modifiers, k.key));
        all.dedup();
        assert_eq!(all.len(), 95);
        assert_eq!(Key::letter('é'), None);
        assert_eq!(Key::letter('\u{7f}'), None);
        for (_, k) in KEYS {
            assert!(
                Key {
                    modifiers: 0,
                    key: *k
                }
                .down()
                .check()
                .is_ok()
            );
        }
    }
}
