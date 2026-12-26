//! The tiny screen as a picture in a file, and its button as a pipe.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use gluur_core::board::DeviceButton;
use rustix::fs::{FileType, Mode, OFlags};
use tiny_screen::{Display, Mono};

/// Large enough to look at.
const SCALE: usize = 4;

pub struct SimDisplay {
    file: File,
    log: File,
    picture: Mono,
    on: bool,
}

impl SimDisplay {
    pub(crate) fn new(file: &Path, log: &Path, width: u16, height: u16) -> io::Result<Self> {
        let mut d = SimDisplay {
            file: File::create(file)?,
            log: OpenOptions::new().create(true).append(true).open(log)?,
            picture: Mono::new(width, height),
            on: false,
        };
        d.write()?;
        Ok(d)
    }

    /// A picture of one size always has the same length, so the new one replaces the old one.
    fn write(&mut self) -> io::Result<()> {
        let png = if self.on {
            self.picture.to_png(SCALE)
        } else {
            use tiny_screen::Canvas;
            let (w, h) = (self.picture.width(), self.picture.height());
            Mono::new(w as u16, h as u16).to_png(SCALE)
        };
        self.file.seek(SeekFrom::Start(0))?;
        self.file.write_all(&png)
    }
}

impl Display for SimDisplay {
    type Picture = Mono;

    fn show(&mut self, picture: &Mono) -> io::Result<()> {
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

    fn contrast(&mut self, _: u8) -> io::Result<()> {
        Ok(())
    }
}

pub struct SimKey {
    pipe: File,
    /// Its end comes next.
    down: bool,
}

impl SimKey {
    pub(crate) fn new(path: &Path) -> io::Result<Self> {
        // One from another start may be there.
        let _ = std::fs::remove_file(path);
        rustix::fs::mknodat(
            rustix::fs::CWD,
            path,
            FileType::Fifo,
            Mode::RUSR | Mode::WUSR,
            0,
        )?;
        // Also for writing, so that it has no end when a writer goes away.
        let pipe = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(OFlags::NONBLOCK.bits() as i32)
            .open(path)?;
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
