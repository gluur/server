//! The simulated computer's screen.

use std::time::Duration;

use font8x8::UnicodeFonts;
use gluur_core::input::{MOUSE_MAX, ToInput};
use gluur_core::sizes::Size;

use crate::exact::yuv::{Yuv420, rgb_to_yuv};

/// Text is drawn at double size, so that one letter is one block of the encoder. On a small screen it has its normal size.
const CELL: usize = 16;
const COLUMNS: usize = 60;
const LINES: usize = 12;

type Colour = (u8, u8, u8);

pub struct Screen {
    cell: usize,
    picture: Yuv420,
    /// What was typed, the last line at the end.
    text: Vec<String>,
    keys: [u8; 6],
    modifiers: u8,
    caps: bool,
    buttons: u8,
    pointer: (usize, usize),
    wheel: i32,
    /// What is in the virtual drive.
    pub disk: String,
}

fn colour(rgb: u32) -> Colour {
    let [_, r, g, b] = rgb.to_be_bytes();
    rgb_to_yuv(r.into(), g.into(), b.into())
}

/// The letter of a key on a US keyboard.
fn letter(key: u8, shift: bool, caps: bool) -> Option<char> {
    let pick = |plain: &str, shifted: &str, i: u8| {
        if shift { shifted } else { plain }.chars().nth(i.into())
    };
    match key {
        0x04..=0x1d => {
            let c = char::from(b'a' + key - 0x04);
            Some(if shift != caps {
                c.to_ascii_uppercase()
            } else {
                c
            })
        }
        0x1e..=0x27 => pick("1234567890", "!@#$%^&*()", key - 0x1e),
        0x2c => Some(' '),
        0x2d..=0x38 => pick("-=[]\\#;'`,./", "_+{}|~:\"~<>?", key - 0x2d),
        _ => None,
    }
}

impl Screen {
    pub fn new(size: Size) -> Self {
        let (width, height) = (size.width.into(), size.height.into());
        let large = width >= 80 * CELL && height >= 45 * CELL;
        Screen {
            cell: if large { CELL } else { CELL / 2 },
            picture: Yuv420::new(width, height),
            text: vec![String::new()],
            keys: [0; 6],
            modifiers: 0,
            caps: false,
            buttons: 0,
            pointer: (width / 2, height / 2),
            wheel: 0,
            disk: String::new(),
        }
    }

    pub fn input(&mut self, event: &ToInput) {
        let (width, height) = (self.picture.width, self.picture.height);
        match event {
            ToInput::Keyboard { modifiers, keys }
            | ToInput::Typed {
                modifiers, keys, ..
            } => {
                let old = std::mem::replace(&mut self.keys, *keys);
                self.modifiers = *modifiers;
                for k in keys.iter().filter(|k| **k != 0 && !old.contains(k)) {
                    self.press(*k);
                }
            }
            ToInput::Mouse {
                buttons,
                x,
                y,
                wheel,
            } => {
                self.buttons = *buttons;
                self.wheel += i32::from(*wheel);
                let scale =
                    |v: u16, size: usize| usize::from(v) * (size - 1) / usize::from(MOUSE_MAX);
                self.pointer = (scale(*x, width), scale(*y, height));
            }
            ToInput::Move {
                buttons,
                dx,
                dy,
                wheel,
            } => {
                self.buttons = *buttons;
                self.wheel += i32::from(*wheel);
                let go = |at: usize, d: i8, size: usize| {
                    at.saturating_add_signed(isize::from(d)).min(size - 1)
                };
                let (x, y) = self.pointer;
                self.pointer = (go(x, *dx, width), go(y, *dy, height));
            }
            ToInput::Release | ToInput::Silent => {
                self.keys = [0; 6];
                self.modifiers = 0;
                self.buttons = 0;
            }
            ToInput::Press(_) | ToInput::Supply(_) => {}
        }
    }

    fn press(&mut self, key: u8) {
        const CTRL_ALT: u8 = 0x05;
        let line = self.text.last_mut().expect("there is always a line");
        match key {
            0x4c if self.modifiers & CTRL_ALT == CTRL_ALT => {
                self.text = vec!["Ctrl+Alt+Del received".into(), String::new()];
            }
            0x28 | 0x58 => self.text.push(String::new()),
            0x2a => {
                if line.pop().is_none() && self.text.len() > 1 {
                    self.text.pop();
                }
            }
            0x39 => self.caps = !self.caps,
            _ if self.modifiers & !0x22 == 0 => {
                if let Some(c) = letter(key, self.modifiers & 0x22 != 0, self.caps) {
                    if line.len() >= COLUMNS {
                        self.text.push(c.into());
                    } else {
                        line.push(c);
                    }
                }
            }
            _ => {}
        }
        let extra = self.text.len().saturating_sub(LINES);
        self.text.drain(..extra);
    }

    /// Writes text at a column and row of 16-pixel cells.
    fn write(&mut self, column: usize, row: usize, text: &str, front: Colour) {
        for (i, c) in text.chars().enumerate() {
            let Some(glyph) = font8x8::BASIC_FONTS.get(c) else {
                continue;
            };
            for (dy, bits) in glyph.iter().enumerate() {
                for dx in (0..8).filter(|dx| bits & (1 << dx) != 0) {
                    let dot = self.cell / 8;
                    let (x, y) = (
                        (column + i) * self.cell + dx * dot,
                        row * self.cell + dy * dot,
                    );
                    self.picture.fill_rect(x, y, x + dot, y + dot, front);
                }
            }
        }
    }

    fn cells(&mut self, x: usize, y: usize, w: usize, h: usize, c: Colour) {
        let cell = self.cell;
        self.picture
            .fill_rect(x * cell, y * cell, (x + w) * cell, (y + h) * cell, c);
    }

    pub fn draw(&mut self, time: Duration) -> &Yuv420 {
        let (desk, window, bar) = (colour(0x2b_4a5e), colour(0xf4_f4f1), colour(0x16_181d));
        let (dark, light, yellow) = (colour(0x16_181d), colour(0xf4_f4f1), colour(0xff_cf33));
        let (width, height) = (self.picture.width, self.picture.height);
        self.picture.fill_rect(0, 0, width, height, desk);
        self.cells(8, 6, 64, 32, window);
        self.cells(8, 6, 64, 3, bar);
        self.write(9, 7, "Simulated computer", light);
        let s = time.as_secs();
        let clock = format!("{:02}:{:02}:{:02}", s / 3600 % 100, s / 60 % 60, s % 60);
        self.write(63, 7, &clock, yellow);

        self.write(10, 10, "Type something or move the mouse.", dark);
        let text = self.text.clone();
        for (i, line) in text.iter().enumerate() {
            self.write(10, 13 + i, line, dark);
        }
        if s.is_multiple_of(2) {
            let column = 10 + text.last().map_or(0, String::len);
            self.cells(column, 13 + text.len() - 1, 1, 1, yellow);
        }

        let names = ["Ctrl", "Shift", "Alt", "Win"];
        let mut held: Vec<String> = (0..4)
            .filter(|i| (self.modifiers | self.modifiers >> 4) & (1 << i) != 0)
            .map(|i| names[i].into())
            .collect();
        held.extend(
            self.keys
                .iter()
                .filter(|k| **k != 0)
                .map(|k| format!("{k:02x}")),
        );
        let held = if held.is_empty() {
            "-".into()
        } else {
            held.join("+")
        };
        let disk = if self.disk.is_empty() {
            "-"
        } else {
            &self.disk
        };
        let disk: String = format!("Drive: {disk}").chars().take(COLUMNS).collect();
        self.write(10, 29, &disk, dark);
        self.write(10, 31, &format!("Keys held: {held}"), dark);
        let caps = if self.caps { "on" } else { "off" };
        self.write(10, 33, &format!("Caps lock: {caps}"), dark);
        let (x, y) = self.pointer;
        self.write(
            10,
            35,
            &format!(
                "Mouse: {x},{y} buttons {} wheel {}",
                self.buttons, self.wheel
            ),
            dark,
        );

        // Something that always moves, to see at a glance whether the picture is live.
        let step = (time.as_millis() / 33 % 120) as usize;
        let at = if step < 60 { step } else { 120 - step };
        self.cells(at + 10, 40, 2, 2, yellow);

        let (x, y) = (x & !1, y & !1);
        let fill = if self.buttons == 0 { light } else { yellow };
        for i in 0..12 {
            self.picture
                .fill_rect(x, y + i * 2, x + i * 2 + 4, y + i * 2 + 2, dark);
            if i > 0 && i < 11 {
                self.picture
                    .fill_rect(x + 2, y + i * 2, x + i * 2, y + i * 2 + 2, fill);
            }
        }
        &self.picture
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(s: &mut Screen, modifiers: u8, key: u8) {
        s.input(&ToInput::Keyboard {
            modifiers,
            keys: [key, 0, 0, 0, 0, 0],
        });
        s.input(&ToInput::Keyboard {
            modifiers: 0,
            keys: [0; 6],
        });
    }

    #[test]
    fn typing_shows_text() {
        let mut s = Screen::new(Size::new(1280, 720));
        for (m, k) in [
            (2, 0x0b),
            (0, 0x0c),
            (0, 0x28),
            (2, 0x1e),
            (0, 0x04),
            (0, 0x2a),
        ] {
            key(&mut s, m, k);
        }
        assert_eq!(s.text, ["Hi", "!"]);
        key(&mut s, 5, 0x4c);
        assert_eq!(s.text[0], "Ctrl+Alt+Del received");
    }

    #[test]
    fn a_lot_of_text_and_every_pointer_position_fit() {
        for size in gluur_core::sizes::COMMON {
            let mut s = Screen::new(size);
            for i in 0..5000 {
                key(&mut s, 0, 0x04 + (i % 26) as u8);
            }
            assert!(s.text.len() <= LINES);
            for v in [0, MOUSE_MAX] {
                s.input(&ToInput::Mouse {
                    buttons: 1,
                    x: v,
                    y: v,
                    wheel: 127,
                });
                s.draw(Duration::from_secs(1 << 40));
            }
        }
    }
}
