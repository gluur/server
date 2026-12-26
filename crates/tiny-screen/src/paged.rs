//! Controllers whose memory has pages of 8 lines: the SSD1306 of Solomon Systech and the SH1106 of Sino Wealth, from their data sheets.

use std::io;

use crate::{Connection, Display, Mono};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Controller {
    Ssd1306,
    Sh1106,
}

/// How the glass is connected to the controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Panel {
    pub controller: Controller,
    pub width: u16,
    pub height: u16,
    /// The column of the controller that is at the left.
    pub first_column: u8,
    /// The number that is sent for the page at the top. It is 0 by the data sheets, and some modules want another one.
    pub first_page: u8,
    /// The number of lines that the controller drives, from 16 to 64.
    pub lines: u8,
    /// Whether neighbouring lines are at opposite sides of the controller ("alternative COM pin configuration").
    pub alternative: bool,
    pub upside_down: bool,
}

impl Panel {
    /// The usual wiring of displays with this size, if it is known.
    pub fn new(controller: Controller, width: u16, height: u16) -> Option<Self> {
        let (first_column, lines, alternative) = match (controller, width, height) {
            (Controller::Ssd1306, 128, 64) => (0, 64, true),
            (Controller::Ssd1306, 128, 32) => (0, 32, false),
            // The small ones are in the middle.
            (Controller::Ssd1306, 64, 48) => (32, 48, true),
            (Controller::Ssd1306, 64, 32) => (32, 64, true),
            // It has 132 columns.
            (Controller::Sh1106, 128, 64) => (2, 64, true),
            _ => return None,
        };
        Some(Panel {
            controller,
            width,
            height,
            first_column,
            first_page: 0,
            lines,
            alternative,
            upside_down: false,
        })
    }
}

const CONTRAST: u8 = 0x7f;

/// A move to another column costs about as many bytes as this many that did not change.
const GAP: usize = 8;

/// A display with one of these controllers.
pub struct Paged<C> {
    connection: C,
    panel: Panel,
    /// What the display has. Nothing is known before the first picture and after an error.
    has: Option<Mono>,
    on: bool,
    contrast: u8,
}

impl<C: Connection> Paged<C> {
    /// Sends nothing yet. [`Display::power`] with `false` is a harmless first command, and shows whether something answers.
    pub fn new(connection: C, panel: Panel) -> io::Result<Self> {
        let pages = u16::from(panel.first_page) + panel.height.div_ceil(8);
        let columns = u16::from(panel.first_column) + panel.width;
        if !(16..=64).contains(&panel.lines) || pages > 16 || columns > 132 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "no such panel"));
        }
        Ok(Paged {
            connection,
            panel,
            has: None,
            on: false,
            contrast: CONTRAST,
        })
    }

    pub fn connection(&mut self) -> &mut C {
        &mut self.connection
    }

    /// Everything but the picture. It ends with the display off.
    fn begin(&mut self) -> io::Result<()> {
        let p = self.panel;
        let mut all = vec![
            0xae, // off
            0xa8,
            p.lines - 1, // lines
            0xd3,
            0,    // no vertical shift
            0x40, // the first line of the memory is at the top
            if p.upside_down { 0xa0 } else { 0xa1 },
            if p.upside_down { 0xc0 } else { 0xc8 },
            0xda,
            if p.alternative { 0x12 } else { 0x02 },
            0x81,
            self.contrast,
            0xa4, // show the memory
            0xa6, // 1 is light
        ];
        // Both make the voltage for the glass themselves, and only while the display is on.
        all.extend(match p.controller {
            Controller::Ssd1306 => [0x8d, 0x14],
            Controller::Sh1106 => [0xad, 0x8b],
        });
        self.connection.command(&all)
    }

    fn update(&mut self, picture: &Mono) -> io::Result<()> {
        // Taken away, so that nothing is known if this fails.
        let has = self.has.take();
        if has.is_none() {
            self.begin()?;
        }
        for (page, new) in picture.pages().enumerate() {
            let old = has.as_ref().and_then(|h| h.pages().nth(page));
            for (start, end) in changes(old, new) {
                let column = self.panel.first_column + start as u8;
                self.connection.command(&[
                    0xb0 | (self.panel.first_page + page as u8),
                    column & 0xf,
                    0x10 | column >> 4,
                ])?;
                self.connection.data(&new[start..end])?;
            }
        }
        if has.is_none() && self.on {
            self.connection.command(&[0xaf])?;
        }
        self.has = Some(picture.clone());
        Ok(())
    }

    /// Sends a command, or leaves it to the start after an error.
    fn later_or_now(&mut self, bytes: &[u8]) -> io::Result<()> {
        if self.has.is_some() {
            self.connection
                .command(bytes)
                .inspect_err(|_| self.has = None)?;
        }
        Ok(())
    }
}

/// The parts of a page that must be sent, as (start, end).
fn changes(old: Option<&[u8]>, new: &[u8]) -> Vec<(usize, usize)> {
    let Some(old) = old else {
        return vec![(0, new.len())];
    };
    let mut parts: Vec<(usize, usize)> = Vec::new();
    for i in (0..new.len()).filter(|i| old[*i] != new[*i]) {
        match parts.last_mut() {
            Some((_, end)) if i - *end < GAP => *end = i + 1,
            _ => parts.push((i, i + 1)),
        }
    }
    parts
}

impl<C: Connection> Display for Paged<C> {
    type Picture = Mono;

    fn show(&mut self, picture: &Mono) -> io::Result<()> {
        use crate::Canvas;
        let size = (picture.width(), picture.height());
        if size != (self.panel.width.into(), self.panel.height.into()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the picture has another size than the display",
            ));
        }
        self.update(picture)
    }

    /// Before the first picture this only says what happens with it, because the memory of the display begins with noise. Off is sent at
    /// once in any case. The picture after that is a whole one, with all settings: so off and on helps a display that lost them.
    fn power(&mut self, on: bool) -> io::Result<()> {
        self.on = on;
        if on {
            self.later_or_now(&[0xaf])
        } else {
            self.has = None;
            self.connection.command(&[0xae])
        }
    }

    fn contrast(&mut self, level: u8) -> io::Result<()> {
        self.contrast = level;
        self.later_or_now(&[0x81, level])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Canvas, Rect, Wire, draw};

    /// A display that does what the data sheets say about these commands.
    struct Glass {
        memory: [[u8; 132]; 8],
        page: usize,
        column: usize,
        on: bool,
        mirrored: bool,
    }

    impl Glass {
        fn new() -> Self {
            Glass {
                memory: [[0xa5; 132]; 8],
                page: 0,
                column: 0,
                on: false,
                mirrored: false,
            }
        }

        fn get(&mut self, sent: &[Vec<u8>]) {
            for m in sent {
                if m[0] == 0x40 {
                    for b in &m[1..] {
                        self.memory[self.page][self.column] = *b;
                        self.column += 1;
                    }
                    continue;
                }
                let mut c = m[1..].iter().copied();
                while let Some(b) = c.next() {
                    match b {
                        0x00..=0x0f => self.column = self.column & 0xf0 | usize::from(b),
                        0x10..=0x1f => {
                            self.column = self.column & 0x0f | usize::from(b & 0xf) << 4;
                        }
                        // The fourth bit is not in the data sheet.
                        0xb0..=0xbf => self.page = usize::from(b & 7),
                        0xae | 0xaf => self.on = b == 0xaf,
                        0xa1 => self.mirrored = true,
                        0x40 | 0xc8 | 0xa4 | 0xa6 => {}
                        0xa8 | 0xd3 | 0xda | 0x81 | 0x8d => {
                            c.next().unwrap();
                        }
                        0xad => assert!(!self.on && c.next() == Some(0x8b)),
                        _ => panic!("unknown command {b:02x}"),
                    }
                }
            }
        }

        fn shows(&self, panel: &Panel) -> Mono {
            let mut m = Mono::new(panel.width, panel.height);
            for y in 0..usize::from(panel.height) {
                for x in 0..usize::from(panel.width) {
                    let b = self.memory[y / 8][usize::from(panel.first_column) + x];
                    m.set(x as i32, y as i32, b >> (y % 8) & 1 == 1);
                }
            }
            m
        }
    }

    fn picture(panel: &Panel) -> Mono {
        let mut m = Mono::new(panel.width, panel.height);
        let area = m.area();
        draw::frame(&mut m, area, true);
        draw::line(&mut m, (0, 0), (40, 30), true);
        m
    }

    #[test]
    fn the_picture_arrives_on_every_panel() {
        for (c, w, h) in [
            (Controller::Ssd1306, 128, 64),
            (Controller::Ssd1306, 128, 32),
            (Controller::Ssd1306, 64, 48),
            (Controller::Ssd1306, 64, 32),
            (Controller::Sh1106, 128, 64),
        ] {
            for first_page in [0, 8] {
                let panel = Panel {
                    first_page,
                    ..Panel::new(c, w, h).unwrap()
                };
                let mut d = Paged::new(Wire::default(), panel).unwrap();
                d.power(true).unwrap();
                let (mut glass, mut m) = (Glass::new(), picture(&panel));
                // Nothing is on before the picture is there, because the memory begins with noise.
                assert!(d.connection().sent.iter().all(|s| !s.contains(&0xaf)));
                for step in 0..3 {
                    m.invert(Rect::new(10 * step, 3, 5, 20));
                    d.show(&m).unwrap();
                    glass.get(&std::mem::take(&mut d.connection().sent));
                    assert_eq!(glass.shows(&panel), m);
                    assert!(glass.on && glass.mirrored);
                }
            }
        }
        assert_eq!(Panel::new(Controller::Sh1106, 64, 32), None);
    }

    #[test]
    fn only_changes_are_sent() {
        let panel = Panel::new(Controller::Ssd1306, 128, 64).unwrap();
        let mut d = Paged::new(Wire::default(), panel).unwrap();
        let mut m = picture(&panel);
        d.show(&m).unwrap();
        d.connection().sent.clear();
        d.show(&m).unwrap();
        assert_eq!(d.connection().sent.len(), 0);
        m.set(70, 20, true);
        d.show(&m).unwrap();
        assert_eq!(
            d.connection().sent,
            [vec![0, 0xb2, 6, 0x14], vec![0x40, 0x10]]
        );
        let new = [1, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
        assert_eq!(changes(Some(&[0; 14]), &new), [(0, 4), (13, 14)]);
    }

    #[test]
    fn after_an_error_everything_is_sent_again() {
        let panel = Panel::new(Controller::Ssd1306, 64, 32).unwrap();
        let mut d = Paged::new(Wire::default(), panel).unwrap();
        d.power(true).unwrap();
        d.contrast(9).unwrap();
        let m = picture(&panel);
        d.show(&m).unwrap();
        d.connection().fails = Some(io::ErrorKind::TimedOut);
        assert!(d.contrast(10).is_err());
        assert!(d.show(&m).is_err());
        let wire = d.connection();
        wire.fails = None;
        wire.sent.clear();
        d.show(&m).unwrap();
        let mut glass = Glass::new();
        glass.get(&d.connection().sent);
        assert!(glass.on);
        assert_eq!(glass.shows(&panel), m);
        assert!(d.connection().sent[0].windows(2).any(|w| w == [0x81, 10]));
    }

    #[test]
    fn off_is_the_command_and_not_a_dark_picture() {
        let panel = Panel::new(Controller::Sh1106, 128, 64).unwrap();
        let mut d = Paged::new(Wire::default(), panel).unwrap();
        assert!(d.connection().sent.is_empty());
        d.power(false).unwrap();
        assert_eq!(d.connection().sent, [[0, 0xae]]);
        d.power(true).unwrap();
        d.show(&picture(&panel)).unwrap();
        d.connection().sent.clear();
        d.power(false).unwrap();
        // A picture that comes now is ready when the display is on again.
        d.show(&Mono::new(128, 64)).unwrap();
        d.power(true).unwrap();
        let sent = &d.connection().sent;
        assert_eq!(
            (&sent[0][..], &sent[sent.len() - 1][..]),
            (&[0, 0xae][..], &[0, 0xaf][..])
        );
        assert_eq!(sent.iter().filter(|s| s.contains(&0xaf)).count(), 1);
    }

    #[test]
    fn wrong_sizes_are_errors() {
        let panel = Panel::new(Controller::Ssd1306, 64, 32).unwrap();
        let mut d = Paged::new(Wire::default(), panel).unwrap();
        assert!(d.show(&Mono::new(128, 64)).is_err());
        for bad in [
            Panel { lines: 15, ..panel },
            Panel {
                first_page: 13,
                ..panel
            },
            Panel {
                first_column: 69,
                ..panel
            },
        ] {
            assert!(Paged::new(Wire::default(), bad).is_err());
        }
        let broken = Wire {
            fails: Some(io::ErrorKind::NotFound),
            ..Wire::default()
        };
        assert!(Paged::new(broken, panel).unwrap().power(false).is_err());
    }
}
