//! Which keys give a character on which keyboard layout. The table is `page/layouts.js`, the same file that the page uses.

use std::collections::HashMap;
use std::sync::LazyLock;

use serde::Deserialize;

use crate::keys::Key;

const SHIFT: u8 = 2;
const ALTGR: u8 = 64;
const SPACE: Key = Key {
    modifiers: 0,
    key: 0x2c,
};
/// These come from a key that waits for the next one, and a space. With the other ones Windows and Linux do not agree.
const ALONE: [char; 3] = ['^', '~', '`'];

/// The keys in the order of the table.
const ROWS: [&[u8]; 4] = [
    &[
        0x35, 0x1e, 0x1f, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x2d, 0x2e,
    ],
    &[
        0x14, 0x1a, 0x08, 0x15, 0x17, 0x1c, 0x18, 0x0c, 0x12, 0x13, 0x2f, 0x30,
    ],
    &[
        0x04, 0x16, 0x07, 0x09, 0x0a, 0x0b, 0x0d, 0x0e, 0x0f, 0x33, 0x34, 0x31,
    ],
    &[
        0x64, 0x1d, 0x1b, 0x06, 0x19, 0x05, 0x11, 0x10, 0x36, 0x37, 0x38,
    ],
];

/// What to press for one character. Some need a second key, such as `^` and then `e`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Strokes {
    pub first: Key,
    pub then: Option<Key>,
}

impl From<Key> for Strokes {
    fn from(first: Key) -> Strokes {
        Strokes { first, then: None }
    }
}

pub type Layout = HashMap<char, Strokes>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Table {
    #[serde(rename = "name")]
    _name: String,
    keys: [[String; 4]; 3],
    dead: HashMap<char, String>,
}

static LAYOUTS: LazyLock<HashMap<String, Layout>> = LazyLock::new(|| {
    let file = include_str!("../../../page/layouts.js");
    let (_, table) = file.split_once("LAYOUTS = ").expect("our own table");
    let table = table.trim_end().trim_end_matches(';');
    let table: HashMap<String, Table> = serde_json::from_str(table).expect("our own table");
    let all = table.into_iter().map(|(name, t)| (name, layout(&t)));
    all.collect()
});

pub fn find(name: &str) -> Option<&'static Layout> {
    LAYOUTS.get(name)
}

fn layout(table: &Table) -> Layout {
    let mut all = Layout::new();
    let mut dead = HashMap::new();
    for (c, key) in [(' ', 0x2c), ('\n', 0x28), ('\t', 0x2b)] {
        all.insert(c, Key { modifiers: 0, key }.into());
    }
    for (rows, modifiers) in table.keys.iter().zip([0, SHIFT, ALTGR]) {
        for (row, keys) in rows.iter().zip(ROWS) {
            for (c, &key) in row.chars().zip(keys) {
                let key = Key { modifiers, key };
                if c == ' ' {
                } else if table.dead.contains_key(&c) {
                    dead.entry(c).or_insert(key);
                } else {
                    all.entry(c).or_insert(key.into());
                }
            }
        }
    }
    // A key of its own is better than two.
    let one = all.clone();
    for (sign, pairs) in &table.dead {
        let Some(&first) = dead.get(sign) else {
            continue;
        };
        let mut pairs = pairs.chars();
        while let (Some(letter), Some(both)) = (pairs.next(), pairs.next()) {
            if let Some(s) = one.get(&letter) {
                let then = Some(s.first);
                all.entry(both).or_insert(Strokes { first, then });
            }
        }
        if ALONE.contains(sign) {
            let then = Some(SPACE);
            all.insert(*sign, Strokes { first, then });
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(layout: &str, c: char) -> Vec<(u8, u8)> {
        let s = find(layout).unwrap()[&c];
        let keys = [Some(s.first), s.then].into_iter().flatten();
        keys.map(|k| (k.modifiers, k.key)).collect()
    }

    #[test]
    fn the_us_layout_is_the_one_of_programs() {
        let us = find("us").unwrap();
        assert_eq!(us.len(), 97);
        for (c, s) in us {
            assert_eq!(Key::letter(*c).map(Strokes::from), Some(*s), "{c:?}");
        }
    }

    #[test]
    fn every_layout_has_all_of_ascii() {
        assert_eq!(LAYOUTS.len(), 8);
        let file = include_str!("../../../page/layouts.js");
        let table = file.split_once("LAYOUTS = ").unwrap().1;
        let table: HashMap<String, Table> =
            serde_json::from_str(table.trim_end().trim_end_matches(';')).unwrap();
        for (name, layout) in &*LAYOUTS {
            for c in (' '..='~').chain(['\n', '\t']) {
                assert!(layout.contains_key(&c), "{name} {c:?}");
            }
            for s in layout.values() {
                assert!(s.first.down().check().is_ok());
                assert!(s.then.is_none_or(|k| k.down().check().is_ok()));
            }
            let mut keys: Vec<_> = layout
                .values()
                .map(|s| {
                    (
                        s.first.modifiers,
                        s.first.key,
                        s.then.map(|k| (k.modifiers, k.key)),
                    )
                })
                .collect();
            keys.sort();
            keys.dedup();
            assert_eq!(keys.len(), layout.len(), "{name}: two on one key");
            let table = &table[name];
            for rows in &table.keys {
                for (row, keys) in rows.iter().zip(ROWS) {
                    assert_eq!(row.chars().count(), keys.len(), "{name} {row}");
                }
            }
            for pairs in table.dead.values() {
                assert_eq!(pairs.chars().count() % 2, 0, "{name} {pairs}");
            }
        }
    }

    #[test]
    fn some_that_everybody_knows() {
        assert_eq!(press("de", 'z'), [(0, 0x1c)]);
        assert_eq!(press("de", '@'), [(64, 0x14)]);
        assert_eq!(press("de", '\u{df}'), [(0, 0x2d)]);
        assert_eq!(press("de", '\u{e9}'), [(0, 0x2e), (0, 0x08)]);
        assert_eq!(press("de", '^'), [(0, 0x35), (0, 0x2c)]);
        assert_eq!(press("de", '|'), [(64, 0x64)]);
        assert_eq!(press("gb", '"'), [(2, 0x1f)]);
        assert_eq!(press("gb", '\\'), [(0, 0x64)]);
        assert_eq!(press("gb", '\u{20ac}'), [(64, 0x21)]);
        for fr in ["fr-windows", "fr-linux", "be"] {
            assert_eq!(press(fr, 'a'), [(0, 0x14)]);
            assert_eq!(press(fr, '1'), [(2, 0x1e)]);
            assert_eq!(press(fr, '.'), [(2, 0x36)]);
            assert_eq!(press(fr, '\u{e9}'), [(0, 0x1f)]);
            assert_eq!(press(fr, '\u{ca}'), [(0, 0x2f), (2, 0x08)]);
            assert_eq!(press(fr, '\u{ef}'), [(2, 0x2f), (0, 0x0c)]);
        }
        // Here the key waits on Windows, and not on Linux.
        assert_eq!(press("fr-windows", '~'), [(64, 0x1f), (0, 0x2c)]);
        assert_eq!(press("fr-linux", '~'), [(64, 0x1f)]);
        assert_eq!(press("es-windows", '~'), [(64, 0x21), (0, 0x2c)]);
        assert_eq!(press("es-linux", '~'), [(64, 0x21)]);
        assert_eq!(press("es-linux", '\u{f1}'), [(0, 0x33)]);
        assert_eq!(press("es-linux", '\u{fc}'), [(2, 0x34), (0, 0x18)]);
        assert_eq!(press("be", '#'), [(64, 0x20)]);
        // Windows gives an acute accent for the key and a space, and Linux an apostrophe.
        assert!(!find("de").unwrap().contains_key(&'\u{b4}'));
        assert!(!find("de").unwrap().contains_key(&'\u{f1}'));
        assert!(find("de-mac").is_none());
    }
}
