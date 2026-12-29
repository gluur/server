use std::fmt;

use crate::{Canvas, Rect, Turn, mono};

/// A colour with 8 bits for each part.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    /// Red has 5 bits, green 6 and blue 5, as small colour displays store it.
    pub fn to_565(self) -> u16 {
        u16::from(self.0 >> 3) << 11 | u16::from(self.1 >> 2) << 5 | u16::from(self.2 >> 3)
    }

    fn from_565(v: u16) -> Self {
        // The highest bits again at the end, so that white is white.
        let part = |at: u32, bits: u32| {
            let n = u32::from(v) >> at & ((1 << bits) - 1);
            (n << (8 - bits) | n >> (2 * bits - 8)) as u8
        };
        Rgb(part(11, 5), part(5, 6), part(0, 5))
    }

    /// So much of `other`, from 0 to 256, and the rest of this one.
    pub fn mixed(self, other: Rgb, part: u32) -> Rgb {
        let mix = |a: u8, b: u8| ((u32::from(a) * (256 - part) + u32::from(b) * part) >> 8) as u8;
        Rgb(
            mix(self.0, other.0),
            mix(self.1, other.1),
            mix(self.2, other.2),
        )
    }
}

/// A picture with 16 bits per pixel, line by line.
#[derive(Clone, PartialEq, Eq)]
pub struct Colors {
    width: usize,
    height: usize,
    pixels: Vec<u16>,
}

impl Colors {
    /// A black picture. More than 4096 pixels in one direction are not tiny.
    pub fn new(width: u16, height: u16) -> Self {
        assert!(width <= 4096 && height <= 4096, "too large");
        let (width, height) = (usize::from(width), usize::from(height));
        Colors {
            width,
            height,
            pixels: vec![0; width * height],
        }
    }

    /// Black outside.
    pub fn get(&self, x: i32, y: i32) -> u16 {
        self.place(x, y).map_or(0, |at| self.pixels[at])
    }

    /// The same picture on a glass that is turned.
    pub fn turned(&self, turn: Turn) -> Self {
        let (w, h) = turn.size((self.width as u16, self.height as u16));
        let mut c = Colors::new(w, h);
        let glass = (i32::from(w), i32::from(h));
        for y in 0..glass.1 {
            for x in 0..glass.0 {
                let (from_x, from_y) = turn.point((x, y), glass);
                c.pixels[(y * glass.0 + x) as usize] = self.get(from_x, from_y);
            }
        }
        c
    }

    /// Copies a picture with 16 bits for each dot to this place. What does not fit is left out.
    pub fn copy_dots(&mut self, (x, y): (i32, i32), width: usize, dots: &[u16]) {
        for (line, dots) in (y..).zip(dots.chunks(width.max(1))) {
            for (column, dot) in (x..).zip(dots) {
                if (0..self.width as i32).contains(&column)
                    && (0..self.height as i32).contains(&line)
                {
                    self.pixels[line as usize * self.width + column as usize] = *dot;
                }
            }
        }
    }

    /// A line of another picture that is as wide.
    pub fn copy_line(&mut self, y: i32, from: &Colors, line: i32) {
        assert_eq!(self.width, from.width, "another width");
        let (to, from_at) = (y as usize * self.width, line as usize * self.width);
        self.pixels[to..to + self.width].copy_from_slice(&from.pixels[from_at..][..self.width]);
    }

    pub fn lines(&self) -> impl Iterator<Item = &[u16]> {
        self.pixels.chunks(self.width.max(1))
    }

    /// Lays a colour over what is there: 0 is nothing of it, and 256 only this one.
    pub fn blend(&mut self, x: i32, y: i32, color: Rgb, part: u32) {
        if let Some(at) = self.place(x, y) {
            let p = &mut self.pixels[at];
            *p = match part {
                0 => return,
                1..=255 => Rgb::from_565(*p).mixed(color, part).to_565(),
                _ => color.to_565(),
            };
        }
    }

    /// Takes over a part of a picture with the same size.
    pub fn copy(&mut self, other: &Colors, area: Rect) {
        assert_eq!((self.width, self.height), (other.width, other.height));
        let r = area.within(self.area());
        for y in r.y..r.y + r.height {
            let start = y as usize * self.width + r.x as usize;
            let part = start..start + r.width as usize;
            self.pixels[part.clone()].copy_from_slice(&other.pixels[part]);
        }
    }

    /// A PNG file with this picture.
    pub fn to_png(&self) -> Vec<u8> {
        let mut data = Vec::with_capacity((self.width * 3 + 1) * self.height);
        for line in self.lines() {
            // No filter.
            data.push(0);
            for p in line {
                let Rgb(r, g, b) = Rgb::from_565(*p);
                data.extend([r, g, b]);
            }
        }
        mono::png(self.width as u32, self.height as u32, [8, 2], &data)
    }

    fn place(&self, x: i32, y: i32) -> Option<usize> {
        let (x, y) = (usize::try_from(x).ok()?, usize::try_from(y).ok()?);
        (x < self.width && y < self.height).then(|| y * self.width + x)
    }
}

impl Canvas for Colors {
    type Color = Rgb;

    fn width(&self) -> i32 {
        self.width as i32
    }

    fn height(&self) -> i32 {
        self.height as i32
    }

    fn set(&mut self, x: i32, y: i32, color: Rgb) {
        self.blend(x, y, color, 256);
    }

    fn fill(&mut self, area: Rect, color: Rgb) {
        let r = area.within(self.area());
        let color = color.to_565();
        for y in r.y..r.y + r.height {
            let start = y as usize * self.width + r.x as usize;
            self.pixels[start..start + r.width as usize].fill(color);
        }
    }
}

/// Thousands of numbers help nobody.
impl fmt::Debug for Colors {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "a picture with {}x{} colours", self.width, self.height)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_survive_as_well_as_they_can() {
        for c in [Rgb(0, 0, 0), Rgb(255, 255, 255)] {
            assert_eq!(Rgb::from_565(c.to_565()), c);
        }
        assert_eq!(Rgb(255, 207, 51).to_565(), 0xfe66);
        for v in 0..=u16::MAX {
            assert_eq!(Rgb::from_565(v).to_565(), v);
        }
    }

    #[test]
    fn nothing_is_drawn_outside() {
        let mut c = Colors::new(3, 2);
        c.fill(Rect::new(-5, 1, 7, 9), Rgb(255, 255, 255));
        c.set(3, 0, Rgb(255, 0, 0));
        c.set(0, -1, Rgb(255, 0, 0));
        assert_eq!(c.pixels, [0, 0, 0, 0xffff, 0xffff, 0]);
        c.blend(0, 0, Rgb(255, 255, 255), 128);
        assert_eq!(c.get(0, 0), Rgb(127, 127, 127).to_565());
        assert_eq!(c.get(-1, 0), 0);
        assert_eq!(&c.to_png()[24..26], &[8, 2]);
    }
}
