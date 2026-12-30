//! What a person does at the keyboard and the mouse, at certain times, and what the simulated computer must have got of it.

use std::path::Path;
use std::time::Duration;

use gluur_core::random::Random;

use super::common::{Server, eventually, lines};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    /// A key of a US keyboard, by its number for USB.
    Key(u8, bool),
    /// Ctrl, Shift, Alt or Win on the left, as in a USB report.
    Modifier(u8, bool),
    /// To a place on a screen of 1280 x 720.
    Move(u16, u16),
    /// The left button.
    Button(bool),
}

pub const CTRL: u8 = 1;
pub const SHIFT: u8 = 2;
pub const Z: u8 = 0x1d;
const C: u8 = 6;
const V: u8 = 0x19;

/// What somebody does, with the time of each act in milliseconds from the start.
#[derive(Default, Clone)]
pub struct Script {
    pub acts: Vec<(u64, Act)>,
    end: u64,
}

impl Script {
    pub fn add(&mut self, at: u64, act: Act) {
        self.acts.push((at, act));
        self.end = self.end.max(at);
    }

    pub fn wait(&mut self, ms: u64) {
        self.end += ms;
    }

    /// Types this fast, so that the next key often comes before the last one is up.
    pub fn text(&mut self, text: &str, random: &mut Random) {
        let mut at = self.end + 50;
        let mut shift = false;
        let mut up = [0; 256];
        for c in text.bytes() {
            let (key, big) = match c {
                b' ' => (0x2c, false),
                c => (c.to_ascii_lowercase() - b'a' + 4, c.is_ascii_uppercase()),
            };
            if big != shift {
                shift = big;
                self.add(at, Act::Modifier(SHIFT, big));
                at += 20;
            }
            // The same key again must go up first.
            at = at.max(up[usize::from(key)] + 20);
            up[usize::from(key)] = at + 30 + random.below(91);
            self.add(at, Act::Key(key, true));
            self.add(up[usize::from(key)], Act::Key(key, false));
            at += 40 + random.below(110);
        }
        if shift {
            self.add(at, Act::Modifier(SHIFT, false));
        }
    }

    pub fn hold(&mut self, key: u8, ms: u64) {
        let at = self.end + 100;
        self.add(at, Act::Key(key, true));
        self.add(at + ms, Act::Key(key, false));
    }

    /// Ctrl+C, and Ctrl+V some moments later.
    pub fn copy_and_paste(&mut self) {
        for key in [C, V] {
            let at = self.end + 100;
            self.add(at, Act::Modifier(CTRL, true));
            self.add(at + 60, Act::Key(key, true));
            self.add(at + 140, Act::Key(key, false));
            self.add(at + 190, Act::Modifier(CTRL, false));
        }
    }

    /// Takes something from one place to another one, and stops for a while before it lets go.
    pub fn drag(&mut self, from: (u16, u16), to: (u16, u16)) {
        let at = self.end + 100;
        self.add(at, Act::Move(from.0, from.1));
        self.add(at + 50, Act::Button(true));
        let between = |a: u16, b: u16, i: u64| a + ((b - a) as u64 * i / 30) as u16;
        for i in 1..=30 {
            let place = Act::Move(between(from.0, to.0, i), between(from.1, to.1, i));
            self.add(at + 50 + i * 30, place);
        }
        self.add(at + 950 + 1500, Act::Button(false));
    }

    /// In the order of the times.
    pub fn sorted(&self) -> Vec<(u64, Act)> {
        let mut all = self.acts.clone();
        all.sort_by_key(|a| a.0);
        all
    }
}

/// All in one: text, a key that is held, key combinations and the mouse.
pub fn everything(seed: u64) -> Script {
    let mut random = Random::new(seed);
    let mut s = Script::default();
    s.text(TEXT, &mut random);
    s.wait(300);
    s.hold(Z, 4000);
    s.wait(300);
    s.copy_and_paste();
    s.wait(300);
    s.drag((200, 200), (900, 500));
    s.wait(300);
    s.text(TEXT, &mut random);
    s
}

pub const TEXT: &str = "The quick brown Fox jumps over the lazy Dog and a book all good";

/// What the computer got.
#[derive(Debug, Default)]
pub struct Got {
    /// Each key that went down, with the modifiers of that moment: letters, `^` for Ctrl, and numbers for others.
    pub text: String,
    /// The mouse button went down or up there.
    pub clicks: Vec<(bool, u32, u32)>,
    /// What is down at the end.
    pub down: Vec<String>,
}

pub fn got(record: &str) -> Got {
    let mut g = Got::default();
    let (mut keys, mut modifiers, mut button) = (Vec::<u8>::new(), 0, false);
    let mut place = (0, 0);
    for line in record.lines() {
        let words: Vec<_> = line.split(' ').collect();
        let hex = |s: &str| u8::from_str_radix(s, 16).unwrap();
        match words[..] {
            ["keyboard", m, ref now @ ..] => {
                modifiers = hex(m);
                let now: Vec<_> = now.iter().map(|k| hex(k)).collect();
                for k in now.iter().filter(|k| !keys.contains(k)) {
                    let c = match k {
                        0x2c => ' ',
                        4..=0x1d => char::from(b'a' + k - 4),
                        _ => '?',
                    };
                    if modifiers & CTRL != 0 {
                        g.text.push('^');
                    }
                    let big = modifiers & SHIFT != 0;
                    g.text.push(if big { c.to_ascii_uppercase() } else { c });
                }
                keys = now;
            }
            ["mouse", b, x, y, _] => {
                place = (x.parse().unwrap(), y.parse().unwrap());
                if (hex(b) & 1 != 0) != button {
                    button = !button;
                    g.clicks.push((button, place.0, place.1));
                }
            }
            ["release"] => {
                if std::mem::take(&mut button) {
                    g.clicks.push((false, place.0, place.1));
                }
                (keys, modifiers) = (Vec::new(), 0);
            }
            _ => panic!("{line}"),
        }
    }
    g.down.extend(keys.iter().map(|k| format!("key {k:02x}")));
    if modifiers != 0 {
        g.down.push(format!("modifiers {modifiers:02x}"));
    }
    if button {
        g.down.push("the mouse button".into());
    }
    g
}

/// How long each key was down on the computer, in milliseconds.
pub fn held(folder: &Path) -> Vec<(u8, u64)> {
    let all = lines(&folder.join("sim/sim-held.log"));
    let all = all.iter().map(|l| l.split_once(' ').unwrap());
    all.map(|(k, ms)| (u8::from_str_radix(k, 16).unwrap(), ms.parse().unwrap()))
        .collect()
}

/// After [`everything`]: each letter once, the held key again and again, and one drag from here to there.
pub fn check_everything(server: &Server, who: &str) {
    let last = TEXT.rsplit(' ').next().unwrap();
    eventually(&format!("{who}: the last word"), || {
        let g = got(&server.record());
        (g.down.is_empty() && g.text.matches(last).count() == 2).then_some(())
    });
    std::thread::sleep(Duration::from_millis(500));
    let g = got(&server.record());
    let held = held(&server.dir.0);
    println!("{who}: {}\n{:?}\n{held:?}", g.text, g.clicks);
    assert_eq!(g.down, [""; 0], "{who}: still down");
    let rest = g.text.strip_prefix(TEXT).and_then(|t| t.strip_suffix(TEXT));
    let rest = rest.unwrap_or_else(|| panic!("{who}: typed {:?}", g.text));
    let z = rest.strip_suffix("^c^v");
    let z = z.unwrap_or_else(|| panic!("{who}: after the text {rest:?}"));
    assert!(!z.is_empty() && z.bytes().all(|b| b == b'z'), "{who}: {z}");
    for (key, ms) in &held {
        assert!(*key == Z || *ms < 250, "{who}: {key:02x} for {ms} ms");
    }
    let long = held.iter().any(|(k, ms)| *k == Z && *ms >= 250);
    assert!(long || z.len() > 1, "{who}: the held key does not repeat");
    // The page needs a click before it hears the keyboard.
    let clicks = if g.clicks.len() == 4 { 2 } else { 0 };
    let [(true, x1, y1), (false, x2, y2)] = g.clicks[clicks..] else {
        panic!("{who}: the mouse button: {:?}", g.clicks)
    };
    assert!(x1 + 5000 < x2 && y1 + 5000 < y2, "{who}: {:?}", g.clicks);
}
