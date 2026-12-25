use std::fs::{File, OpenOptions};
use std::io::{self, Seek, Write};
use std::os::unix::fs::FileExt;
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};

use gluur_core::board::VirtualDrive;
use gluur_core::media::{CD_LIMIT, Image};

/// Not the first byte of any message about keys or mouse.
const DISK: u8 = 0xf0;
/// Room for the longest name of an image.
const LENGTH: usize = 200;

/// Reads the name of a disk like a computer does, records it and shows it on the simulated screen.
pub struct SimDrive {
    record: File,
    socket: UnixDatagram,
    screen: PathBuf,
    /// Remembers what is inside, like a kernel does when our process ends: `cd` or `disk`, and the name of the image.
    memory: File,
    /// While this file is there, the computer has locked the drive.
    locked: PathBuf,
}

/// The name of a CD. ECMA-119, 8.4: "volume identifier" of the first descriptor.
fn label(file: &File) -> io::Result<String> {
    let mut d = [0; 72];
    file.read_exact_at(&mut d, 16 * 2048)?;
    if d[1..6] != *b"CD001" {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "not a CD"));
    }
    let name = d[40..72].iter().map(|b| char::from(*b));
    let name: String = name.filter(|c| (' '..='~').contains(c)).collect();
    Ok(name.trim().to_owned())
}

/// The text for the screen, if this message is about the drive.
pub(crate) fn text(message: &[u8]) -> Option<String> {
    let text = message.strip_prefix(&[DISK])?;
    Some(String::from_utf8_lossy(text).into_owned())
}

impl SimDrive {
    pub(crate) fn new(record: &Path, screen: PathBuf) -> io::Result<Self> {
        let socket = UnixDatagram::unbound()?;
        socket.set_nonblocking(true)?;
        Ok(SimDrive {
            record: OpenOptions::new().append(true).create(true).open(record)?,
            socket,
            screen,
            locked: record.with_file_name("locked"),
            memory: OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(record.with_extension("now"))?,
        })
    }

    fn remember(&mut self, what: &str) -> io::Result<()> {
        // Always the same length, so that nothing of the old one is left.
        self.memory.rewind()?;
        self.memory.write_all(format!("{what:LENGTH$}").as_bytes())
    }

    fn show(&mut self, line: &str, text: &str) -> io::Result<()> {
        self.record.write_all(format!("{line}\n").as_bytes())?;
        let mut message = vec![DISK];
        message.extend_from_slice(text.as_bytes());
        let _ = self.socket.send_to(&message, &self.screen);
        Ok(())
    }
}

impl VirtualDrive for SimDrive {
    fn cd_limit(&self) -> u64 {
        CD_LIMIT
    }

    fn inserted(&mut self) -> io::Result<Option<(Image, bool)>> {
        let mut text = [0; LENGTH];
        let n = self.memory.read_at(&mut text, 0)?;
        let text = String::from_utf8_lossy(&text[..n]);
        let inside = text.trim_end().split_once(' ');
        Ok(inside.and_then(|(kind, name)| Some((Image::new(name)?, kind == "cd"))))
    }

    fn insert(&mut self, image: &Image, cd: bool, file: File, size: u64) -> io::Result<()> {
        let (kind, name) = if cd {
            ("cd", label(&file)?)
        } else {
            ("disk", image.name().to_owned())
        };
        self.remember(&format!("{kind} {}", image.name()))?;
        self.show(
            &format!("insert {kind} {size} {name}"),
            &format!("{kind} {name}"),
        )
    }

    fn eject(&mut self) -> io::Result<()> {
        if self.locked.exists() {
            return Err(io::ErrorKind::ResourceBusy.into());
        }
        self.force()
    }

    fn can_force(&self) -> bool {
        true
    }

    fn force(&mut self) -> io::Result<()> {
        if self.inserted()?.is_some() {
            self.remember("")?;
            self.show("eject", "")?;
        }
        Ok(())
    }
}
