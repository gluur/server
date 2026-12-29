use std::fmt;

use crate::{Canvas, Rect, Turn};

/// A picture with one bit per pixel. Each byte is a column of 8 pixels with the top one in the lowest bit, and the bytes go from left to
/// right and then down, as the memory of an SSD1306.
#[derive(Clone, PartialEq, Eq)]
pub struct Mono {
    width: usize,
    height: usize,
    bytes: Vec<u8>,
}

impl Mono {
    /// A dark picture. More than 4096 pixels in one direction are not tiny.
    pub fn new(width: u16, height: u16) -> Self {
        assert!(width <= 4096 && height <= 4096, "too large");
        let (width, height) = (usize::from(width), usize::from(height));
        Mono {
            width,
            height,
            bytes: vec![0; width * height.div_ceil(8)],
        }
    }

    /// From lines of text, with `#` for each lit pixel.
    pub fn from_art(lines: &[&str]) -> Self {
        let width = lines.iter().map(|l| l.len()).max().unwrap_or(0);
        let small = |n: usize| u16::try_from(n).expect("a small picture");
        let mut m = Mono::new(small(width), small(lines.len()));
        for (y, line) in lines.iter().enumerate() {
            for (x, _) in line.bytes().enumerate().filter(|(_, b)| *b == b'#') {
                m.set(x as i32, y as i32, true);
            }
        }
        m
    }

    pub fn get(&self, x: i32, y: i32) -> bool {
        self.place(x, y)
            .is_some_and(|(at, bit)| self.bytes[at] & bit != 0)
    }

    /// The same picture on a glass that is turned.
    pub fn turned(&self, turn: Turn) -> Self {
        let (w, h) = turn.size((self.width as u16, self.height as u16));
        let mut m = Mono::new(w, h);
        for y in 0..i32::from(h) {
            for x in 0..i32::from(w) {
                let (from_x, from_y) = turn.point((x, y), (w.into(), h.into()));
                m.set(x, y, self.get(from_x, from_y));
            }
        }
        m
    }

    pub fn clear(&mut self) {
        self.bytes.fill(0);
    }

    /// Makes light what was dark, and dark what was light.
    pub fn invert(&mut self, area: Rect) {
        let r = area.within(self.area());
        for y in r.y..r.y + r.height {
            for x in r.x..r.x + r.width {
                self.set(x, y, !self.get(x, y));
            }
        }
    }

    /// Each has 8 lines.
    pub fn pages(&self) -> impl Iterator<Item = &[u8]> {
        self.bytes.chunks(self.width.max(1))
    }

    /// A PNG file with this picture, each pixel as a square with `scale` pixels on each side.
    pub fn to_png(&self, scale: usize) -> Vec<u8> {
        let (w, h) = (self.width * scale, self.height * scale);
        let mut lines = Vec::new();
        for y in 0..h {
            // No filter.
            lines.push(0);
            let mut line = vec![0u8; w.div_ceil(8)];
            for x in (0..w).filter(|x| self.get((x / scale) as i32, (y / scale) as i32)) {
                line[x / 8] |= 0x80 >> (x % 8);
            }
            lines.extend(line);
        }
        png(w as u32, h as u32, [1, 0], &lines)
    }

    fn place(&self, x: i32, y: i32) -> Option<(usize, u8)> {
        let (x, y) = (usize::try_from(x).ok()?, usize::try_from(y).ok()?);
        (x < self.width && y < self.height).then(|| (y / 8 * self.width + x, 1 << (y % 8)))
    }
}

impl Canvas for Mono {
    type Color = bool;

    fn width(&self) -> i32 {
        self.width as i32
    }

    fn height(&self) -> i32 {
        self.height as i32
    }

    fn set(&mut self, x: i32, y: i32, on: bool) {
        if let Some((at, bit)) = self.place(x, y) {
            if on {
                self.bytes[at] |= bit;
            } else {
                self.bytes[at] &= !bit;
            }
        }
    }
}

/// The same text as for [`Mono::from_art`], so that a failed test shows the picture.
impl fmt::Debug for Mono {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        for y in 0..self.height {
            writeln!(f)?;
            for x in 0..self.width {
                f.write_str(if self.get(x as i32, y as i32) {
                    "#"
                } else {
                    "."
                })?;
            }
        }
        Ok(())
    }
}

/// Grey with one bit, and not compressed: these pictures are small, and so nothing else is needed for it.
/// `kind`: the bits of each part, and the type of the colours.
pub(crate) fn png(width: u32, height: u32, kind: [u8; 2], lines: &[u8]) -> Vec<u8> {
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut part = |name: &[u8; 4], data: &[u8]| {
        out.extend((data.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend(name);
        out.extend(data);
        let sum = crc(&out[start..]);
        out.extend(sum.to_be_bytes());
    };
    let mut head = [width.to_be_bytes(), height.to_be_bytes()].concat();
    head.extend([kind[0], kind[1], 0, 0, 0]);
    part(b"IHDR", &head);
    let mut data = vec![0x78, 0x01];
    let mut blocks = lines.chunks(0xffff).peekable();
    while let Some(b) = blocks.next() {
        let n = b.len() as u16;
        data.push(u8::from(blocks.peek().is_none()));
        data.extend(n.to_le_bytes());
        data.extend((!n).to_le_bytes());
        data.extend(b);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for x in lines {
        a = (a + u32::from(*x)) % 65521;
        b = (b + a) % 65521;
    }
    data.extend((b << 16 | a).to_be_bytes());
    part(b"IDAT", &data);
    part(b"IEND", &[]);
    out
}

fn crc(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(!0, |c, b| {
        (0..8).fold(c ^ u32::from(*b), |c, _| {
            c >> 1 ^ if c & 1 == 1 { 0xedb8_8320 } else { 0 }
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_byte_is_a_column_with_the_top_in_the_lowest_bit() {
        let mut m = Mono::new(3, 10);
        m.set(1, 0, true);
        m.set(1, 7, true);
        m.set(2, 9, true);
        for (x, y) in [(-1, 0), (3, 0), (0, -1), (0, 10), (i32::MAX, i32::MIN)] {
            m.set(x, y, true);
            assert!(!m.get(x, y));
        }
        let pages: Vec<_> = m.pages().collect();
        assert_eq!(pages, [[0, 0x81, 0], [0, 0, 2]]);
        m.set(1, 7, false);
        assert_eq!(m.bytes[1], 1);
    }

    #[test]
    fn text_becomes_a_picture_and_back() {
        let art = ["#..", ".##", "..#"];
        let mut m = Mono::from_art(&art);
        assert_eq!(format!("{m:?}"), "\n#..\n.##\n..#");
        m.invert(Rect::new(0, 0, 2, 2));
        assert_eq!(format!("{m:?}"), "\n.#.\n#.#\n..#");
    }

    #[test]
    fn a_png_has_the_right_sums() {
        // The end of each PNG file is the same, and its sum is known.
        assert_eq!(crc(b"IEND"), 0xae42_6082);
        let png = Mono::from_art(&["#."]).to_png(3);
        assert_eq!(&png[16..25], [0, 0, 0, 6, 0, 0, 0, 3, 1]);
        // Three lines, each without a filter and then half light.
        let at = png.windows(4).position(|w| w == b"IDAT").unwrap() + 4;
        assert_eq!(
            png[at..at + 13],
            [0x78, 1, 1, 6, 0, 0xf9, 0xff, 0, 0xe0, 0, 0xe0, 0, 0xe0]
        );
    }
}
