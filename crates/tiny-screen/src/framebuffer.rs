use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

use crate::{Canvas, Colors, Display};

/// How the picture is turned on the glass, clockwise. The same as the numbers 0, 90, 180 and 270 of LVGL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Turn {
    No,
    Quarter,
    Half,
    ThreeQuarters,
}

impl Turn {
    /// The place in the picture for a place on the glass, which has this size.
    pub fn point(self, (x, y): (i32, i32), (width, height): (i32, i32)) -> (i32, i32) {
        match self {
            Turn::No => (x, y),
            Turn::Quarter => (height - 1 - y, x),
            Turn::Half => (width - 1 - x, height - 1 - y),
            Turn::ThreeQuarters => (y, width - 1 - x),
        }
    }

    pub fn upside_down(self) -> Self {
        match self {
            Turn::No => Turn::Half,
            Turn::Quarter => Turn::ThreeQuarters,
            Turn::Half => Turn::No,
            Turn::ThreeQuarters => Turn::Quarter,
        }
    }

    fn swaps(self) -> bool {
        matches!(self, Turn::Quarter | Turn::ThreeQuarters)
    }
}

/// A display with colours that Linux drives, through `/dev/fb0`, and its backlight. After [`Self::open`] it only uses open files, so a program
/// can give up all other rights. It must be the only user of the framebuffer; the console of the kernel is one too.
#[derive(Debug)]
pub struct Framebuffer {
    file: File,
    light: File,
    /// The largest value of the backlight.
    most: u32,
    level: u8,
    on: bool,
    width: usize,
    height: usize,
    /// Bytes from one line to the next.
    stride: usize,
    turn: Turn,
    /// What the glass shows, line by line. `None`: not known.
    shown: Option<Vec<u8>>,
}

impl Framebuffer {
    /// `about` is its folder like `/sys/class/graphics/fb0`, and `light` the one of the backlight, like `/sys/class/backlight/backlight`.
    pub fn open(device: &Path, about: &Path, light: &Path) -> io::Result<Self> {
        let odd = |what: &str| io::Error::other(format!("{}: {what}", about.display()));
        let size = text(&about.join("virtual_size"))?;
        let size = size.split_once(',');
        let size = size.and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)));
        let (width, height): (usize, usize) = size.ok_or_else(|| odd("no size"))?;
        if !(1..=4096).contains(&width) || !(1..=4096).contains(&height) {
            return Err(odd("an impossible size"));
        }
        let bits = about.join("bits_per_pixel");
        if text(&bits)? != "16" {
            return Err(odd("it does not have 16 bits per pixel"));
        }
        let stride = text(&about.join("stride"))?.parse().unwrap_or(0);
        if stride < 2 * width {
            return Err(odd("its lines are too short"));
        }
        // The same value again, but this turns the display on. Without the console of the kernel nobody else does.
        std::fs::write(&bits, "16")?;
        let most = text(&light.join("max_brightness"))?.parse().unwrap_or(0);
        let light = OpenOptions::new()
            .write(true)
            .open(light.join("brightness"))?;
        Ok(Framebuffer {
            file: OpenOptions::new().write(true).open(device)?,
            light,
            most,
            level: 255,
            on: false,
            width,
            height,
            stride,
            turn: Turn::No,
            shown: None,
        })
    }

    pub fn turned(self, turn: Turn) -> Self {
        Framebuffer { turn, ..self }
    }

    /// The width and height of the glass.
    pub fn glass(&self) -> (u16, u16) {
        (self.width as u16, self.height as u16)
    }

    /// The size of a picture for it.
    pub fn size(&self) -> (u16, u16) {
        let (w, h) = self.glass();
        if self.turn.swaps() { (h, w) } else { (w, h) }
    }

    /// The bytes as they are on the glass.
    fn bytes(&self, p: &Colors) -> Vec<u8> {
        let glass = (self.width as i32, self.height as i32);
        let mut all = Vec::with_capacity(2 * self.width * self.height);
        for y in 0..glass.1 {
            for x in 0..glass.0 {
                let (x, y) = self.turn.point((x, y), glass);
                all.extend(p.get(x, y).to_ne_bytes());
            }
        }
        all
    }

    fn write(&mut self, new: &[u8], old: Option<&[u8]>) -> io::Result<()> {
        let line = 2 * self.width;
        for (y, l) in new.chunks(line).enumerate() {
            if old.is_none_or(|o| o[y * line..][..line] != *l) {
                self.file.seek(SeekFrom::Start((y * self.stride) as u64))?;
                self.file.write_all(l)?;
            }
        }
        Ok(())
    }

    fn shine(&mut self) -> io::Result<()> {
        let value = if self.on {
            // The lowest level is still light.
            (u64::from(self.most) * u64::from(self.level) / 255).max(1)
        } else {
            0
        };
        self.light.seek(SeekFrom::Start(0))?;
        self.light.write_all(format!("{value}\n").as_bytes())
    }
}

fn text(file: &Path) -> io::Result<String> {
    let mut s = String::new();
    let to = |e: io::Error| io::Error::new(e.kind(), format!("{}: {e}", file.display()));
    let f = File::open(file).map_err(to)?;
    f.take(100).read_to_string(&mut s).map_err(to)?;
    Ok(s.trim().to_owned())
}

impl Display for Framebuffer {
    type Picture = Colors;

    fn show(&mut self, picture: &Colors) -> io::Result<()> {
        let size = (picture.width(), picture.height());
        let (w, h) = self.size();
        assert_eq!(size, (w.into(), h.into()), "a picture for another display");
        let new = self.bytes(picture);
        let old = self.shown.take();
        self.write(&new, old.as_deref())?;
        self.shown = Some(new);
        Ok(())
    }

    fn power(&mut self, on: bool) -> io::Result<()> {
        self.on = on;
        self.shine()
    }

    fn contrast(&mut self, level: u8) -> io::Result<()> {
        self.level = level;
        self.shine()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Rgb;

    /// A corner of the picture lands where it should, and each point of the glass finds its way back.
    #[test]
    fn a_picture_is_turned_and_only_changes_are_written() {
        let d = std::env::temp_dir().join(format!("gluur-fb-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        for (name, value) in [
            ("virtual_size", "3,4\n"),
            ("bits_per_pixel", "16\n"),
            ("stride", "8\n"),
            ("max_brightness", "255\n"),
            ("brightness", ""),
        ] {
            std::fs::write(d.join(name), value).unwrap();
        }
        let device = d.join("fb");
        for (turn, size, corner) in [
            (Turn::No, (3, 4), (0, 0)),
            (Turn::Quarter, (4, 3), (0, 3)),
            (Turn::Half, (3, 4), (2, 3)),
            (Turn::ThreeQuarters, (4, 3), (2, 0)),
        ] {
            std::fs::write(&device, [7; 32]).unwrap();
            let mut f = Framebuffer::open(&device, &d, &d).unwrap().turned(turn);
            assert_eq!((f.glass(), f.size()), ((3, 4), size));
            let mut p = Colors::new(size.0, size.1);
            p.set(0, 0, Rgb(255, 255, 255));
            f.show(&p).unwrap();
            let mut wanted = [0; 32];
            wanted[corner.1 * 8 + corner.0 * 2..][..2].fill(255);
            // What is between the lines is not ours.
            for line in wanted.chunks_mut(8) {
                line[6..].fill(7);
            }
            assert_eq!(std::fs::read(&device).unwrap(), wanted, "{turn:?}");
            let back = turn.point((corner.0 as i32, corner.1 as i32), (3, 4));
            assert_eq!(back, (0, 0));
            assert_eq!(turn.upside_down().upside_down(), turn);
            // The other lines are not written again.
            std::fs::write(&device, [7; 32]).unwrap();
            p.set(0, 0, Rgb(0, 0, 0));
            f.show(&p).unwrap();
            let changed = std::fs::read(&device).unwrap();
            assert_eq!(changed.iter().filter(|b| **b == 0).count(), 6);
        }
        let mut f = Framebuffer::open(&device, &d, &d).unwrap();
        let light = || std::fs::read_to_string(d.join("brightness")).unwrap();
        f.contrast(80).unwrap();
        assert_eq!(light(), "0\n", "it is off");
        f.power(true).unwrap();
        assert_eq!(light(), "80\n");
        std::fs::write(d.join("bits_per_pixel"), "32\n").unwrap();
        assert!(Framebuffer::open(&device, &d, &d).is_err());
        std::fs::remove_dir_all(&d).unwrap();
    }
}
