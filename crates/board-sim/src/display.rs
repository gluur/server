//! The small screen as a picture in a file, and its button and the fingers on it as pipes.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use gluur_core::board::{DeviceButton, Touch, TouchPanel};
use rustix::fs::{FileType, Mode, OFlags};
use tiny_screen::{Colors, Display, Mono};

/// Large enough to look at.
const SCALE: usize = 4;

/// Pictures of both kinds become a file.
pub trait Png: Clone {
    fn png(&self) -> Vec<u8>;
}

impl Png for Mono {
    fn png(&self) -> Vec<u8> {
        self.to_png(SCALE)
    }
}

impl Png for Colors {
    fn png(&self) -> Vec<u8> {
        self.to_png()
    }
}

pub struct SimDisplay<P> {
    file: File,
    log: File,
    dark: P,
    picture: P,
    on: bool,
}

impl<P: Png> SimDisplay<P> {
    pub(crate) fn new(file: &Path, log: &Path, dark: P) -> io::Result<Self> {
        let mut d = SimDisplay {
            file: File::create(file)?,
            log: OpenOptions::new().create(true).append(true).open(log)?,
            picture: dark.clone(),
            dark,
            on: false,
        };
        d.write()?;
        Ok(d)
    }

    /// A picture of one size always has the same length, so the new one replaces the old one.
    fn write(&mut self) -> io::Result<()> {
        let shown = if self.on { &self.picture } else { &self.dark };
        self.file.seek(SeekFrom::Start(0))?;
        self.file.write_all(&shown.png())
    }
}

impl<P: Png> Display for SimDisplay<P> {
    type Picture = P;

    fn show(&mut self, picture: &P) -> io::Result<()> {
        self.picture = picture.clone();
        self.write()
    }

    fn power(&mut self, on: bool) -> io::Result<()> {
        if self.on != on {
            self.on = on;
            self.log.write_all(if on { b"on\n" } else { b"off\n" })?;
        }
        self.write()
    }

    fn contrast(&mut self, level: u8) -> io::Result<()> {
        self.log.write_all(format!("light {level}\n").as_bytes())
    }
}

/// A pipe that others write to.
fn pipe(path: &Path) -> io::Result<File> {
    // One from another start may be there.
    let _ = std::fs::remove_file(path);
    let mode = Mode::RUSR | Mode::WUSR;
    rustix::fs::mknodat(rustix::fs::CWD, path, FileType::Fifo, mode, 0)?;
    // Also for writing, so that it has no end when a writer goes away.
    OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(OFlags::NONBLOCK.bits() as i32)
        .open(path)
}

pub struct SimTouch {
    pipe: File,
    line: String,
}

impl SimTouch {
    pub(crate) fn new(path: &Path) -> io::Result<Self> {
        let line = String::new();
        pipe(path).map(|pipe| SimTouch { pipe, line })
    }
}

impl TouchPanel for SimTouch {
    fn fd(&self) -> BorrowedFd<'_> {
        self.pipe.as_fd()
    }

    fn next(&mut self) -> io::Result<Option<Touch>> {
        let mut one = [0];
        loop {
            match self.pipe.read(&mut one) {
                Ok(1) if one[0] == b'\n' => {
                    let line = std::mem::take(&mut self.line);
                    let place = line.split_once(' ');
                    let place = place.and_then(|(x, y)| Some((x.parse().ok()?, y.parse().ok()?)));
                    match (&*line, place) {
                        ("up", _) => return Ok(Some(Touch::Up)),
                        ("lost", _) => return Ok(Some(Touch::Lost)),
                        (_, Some((x, y))) => return Ok(Some(Touch::At(x, y))),
                        _ => {}
                    }
                }
                Ok(1) => self.line.push(one[0].into()),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(None),
                Ok(_) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Err(e) => return Err(e),
            }
        }
    }
}

pub struct SimKey {
    pipe: File,
    /// Its end comes next.
    down: bool,
}

impl SimKey {
    pub(crate) fn new(path: &Path) -> io::Result<Self> {
        let pipe = pipe(path)?;
        Ok(SimKey { pipe, down: false })
    }
}

impl DeviceButton for SimKey {
    fn fd(&self) -> BorrowedFd<'_> {
        self.pipe.as_fd()
    }

    fn next(&mut self) -> io::Result<Option<bool>> {
        if std::mem::take(&mut self.down) {
            return Ok(Some(false));
        }
        let mut one = [0];
        loop {
            match self.pipe.read(&mut one) {
                Ok(1) if one[0] == b'\n' => {
                    self.down = true;
                    return Ok(Some(true));
                }
                Ok(1) => {}
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(None),
                Ok(_) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Err(e) => return Err(e),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_a_press_and_the_picture_goes_dark() {
        let d = std::env::temp_dir().join(format!("gluur-display-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let mut key = crate::key(&d).unwrap();
        assert_eq!(key.next().unwrap(), None);
        std::fs::write(crate::key_file(&d), "\nx\n").unwrap();
        for e in [Some(true), Some(false), Some(true), Some(false), None] {
            assert_eq!(key.next().unwrap(), e);
        }
        let mut s = crate::display(&d, 64, 32).unwrap();
        let file = || std::fs::read(crate::display_file(&d)).unwrap();
        let black = file();
        let picture = Mono::from_art(&[".#".repeat(32).as_str(); 32]);
        s.show(&picture).unwrap();
        assert_eq!(file(), black);
        s.power(true).unwrap();
        assert_eq!(file(), picture.to_png(SCALE));
        s.power(false).unwrap();
        assert_eq!(file(), black);
        assert_eq!(std::fs::read(crate::display_log(&d)).unwrap(), b"on\noff\n");
        std::fs::remove_dir_all(&d).unwrap();
    }
}
