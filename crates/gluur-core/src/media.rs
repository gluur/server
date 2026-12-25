//! Virtual media: an image that the attached computer sees as a CD or a USB disk.
//!
//! The web role keeps the images. It hands the drive role an open file and never a path, so that one, or a driver that works for it,
//! cannot be made to read another file of the device.

use std::io::{self, IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags,
};

use crate::wire::{Bad, Fields};

pub const NAME_MAX: usize = 100;

/// Whether this can be the name of an image. It is also the name of its file, so there is nothing in it that means something in a path.
pub fn is_name(name: &str) -> bool {
    let known = |c: char| c.is_ascii_alphanumeric() || " ._-+()".contains(c);
    let lower = name.to_ascii_lowercase();
    name.len() <= NAME_MAX
        && name.chars().all(known)
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && (lower.ends_with(".iso") || lower.ends_with(".img"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    name: String,
}

impl Image {
    pub fn new(name: &str) -> Option<Self> {
        is_name(name).then(|| Image { name: name.into() })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    fn read(f: &mut Fields<'_>) -> Result<Self, Bad> {
        let name = std::str::from_utf8(f.rest()).map_err(|_| Bad::Value("name"))?;
        Image::new(name).ok_or(Bad::Value("name"))
    }
}

/// The kernel of the stock system cuts off a CD from this size on. s8-host-control.md, 7.
pub const CD_LIMIT: u64 = 1_152_000 * 2048;
/// A smaller CD is refused by the kernel.
pub const CD_LEAST: u64 = 300 * 2048;

/// Why the last image is not in the drive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    /// It cannot be used.
    Image,
    /// It is too small or too large for a CD.
    CdSize,
    /// The computer has locked the drive, so the old one is still in it.
    Locked,
}

impl Problem {
    const ALL: [Problem; 3] = [Problem::Image, Problem::CdSize, Problem::Locked];
}

/// What the drive role tells the web role.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DriveState {
    /// The image, and whether it is a CD.
    pub inserted: Option<(Image, bool)>,
    pub problem: Option<Problem>,
    /// Images that are not smaller cannot be a CD.
    pub cd_limit: u64,
    /// An image can be taken out of a locked drive.
    pub can_force: bool,
}

pub fn send_state(to: impl AsFd, s: &DriveState) -> io::Result<()> {
    let mut data = vec![s.problem.map_or(0, |p| p as u8 + 1)];
    data.extend_from_slice(&s.cd_limit.to_le_bytes());
    data.push(s.can_force.into());
    if let Some((image, cd)) = &s.inserted {
        data.push((*cd).into());
        data.extend_from_slice(image.name.as_bytes());
    }
    let flags = SendFlags::NOSIGNAL | SendFlags::DONTWAIT;
    rustix::net::send(to, &data, flags)?;
    Ok(())
}

/// The next message of the drive role. `None` means that it is gone.
pub fn receive_state(from: impl AsFd) -> io::Result<Option<DriveState>> {
    let mut data = [0; NAME_MAX + 11];
    let (_, n) = rustix::net::recv(from, &mut data, RecvFlags::TRUNC)?;
    if n == 0 {
        return Ok(None);
    }
    let read = || {
        let mut f = Fields(data.get(..n).ok_or(Bad::TooBig)?);
        let problem = match f.u8()? {
            0 => None,
            n => Some(
                *Problem::ALL
                    .get(n as usize - 1)
                    .ok_or(Bad::Value("problem"))?,
            ),
        };
        let cd_limit = f.u64()?;
        let can_force = f.flag()?;
        let inserted = match f.end() {
            Ok(()) => None,
            Err(_) => {
                let cd = f.flag()?;
                Some((Image::read(&mut f)?, cd))
            }
        };
        Ok(DriveState {
            inserted,
            problem,
            cd_limit,
            can_force,
        })
    };
    read()
        .map(Some)
        .map_err(|e: Bad| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// From the web role to the drive role, one packet for each.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToDrive {
    /// Comes with the open file.
    Insert { image: Image, cd: bool },
    Eject {
        /// Also when the computer has locked the drive.
        force: bool,
    },
}

/// Sends without waiting.
pub fn send(to: impl AsFd, message: &ToDrive, file: Option<BorrowedFd<'_>>) -> io::Result<()> {
    let mut data = Vec::new();
    match message {
        ToDrive::Insert { image, cd } => {
            data.extend_from_slice(&[1, (*cd).into()]);
            data.extend_from_slice(image.name.as_bytes());
        }
        ToDrive::Eject { force } => data.extend_from_slice(&[2, (*force).into()]),
    }
    let files: Vec<_> = file.into_iter().collect();
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut extra = SendAncillaryBuffer::new(&mut space);
    if !files.is_empty() && !extra.push(SendAncillaryMessage::ScmRights(&files)) {
        return Err(io::Error::other("no room for a file"));
    }
    let flags = SendFlags::NOSIGNAL | SendFlags::DONTWAIT;
    rustix::net::sendmsg(to, &[IoSlice::new(&data)], &mut extra, flags)?;
    Ok(())
}

/// The next message. `None` means that the web role is gone.
pub fn receive(from: impl AsFd) -> io::Result<Option<(ToDrive, Option<OwnedFd>)>> {
    let mut data = [0; NAME_MAX + 3];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut extra = RecvAncillaryBuffer::new(&mut space);
    let got = rustix::net::recvmsg(
        from,
        &mut [IoSliceMut::new(&mut data)],
        &mut extra,
        RecvFlags::CMSG_CLOEXEC,
    )?;
    if got.bytes == 0 {
        return Ok(None);
    }
    let file = extra.drain().find_map(|m| match m {
        RecvAncillaryMessage::ScmRights(mut files) => files.next(),
        _ => None,
    });
    let bad = |what: String| io::Error::new(io::ErrorKind::InvalidData, what);
    if got
        .flags
        .intersects(ReturnFlags::TRUNC | ReturnFlags::CTRUNC)
    {
        return Err(bad("message is too big".into()));
    }
    let mut f = Fields(&data[..got.bytes]);
    let message = parse(&mut f).map_err(|e| bad(e.to_string()))?;
    if matches!(message, ToDrive::Insert { .. }) != file.is_some() {
        return Err(bad("a file is missing or too many".into()));
    }
    Ok(Some((message, file)))
}

fn parse(f: &mut Fields<'_>) -> Result<ToDrive, Bad> {
    let message = match f.u8()? {
        1 => {
            let cd = f.flag()?;
            let image = Image::read(f)?;
            ToDrive::Insert { image, cd }
        }
        2 => ToDrive::Eject { force: f.flag()? },
        k => return Err(Bad::Kind(k)),
    };
    f.end()?;
    Ok(message)
}

/// Whether this file can be an image: an ordinary file with something in it, that was opened only for reading.
pub fn check_file(file: impl AsFd) -> io::Result<u64> {
    use rustix::fs::{FileType, OFlags};
    let bad = |what| Err(io::Error::new(io::ErrorKind::InvalidInput, what));
    let about = rustix::fs::fstat(&file)?;
    if FileType::from_raw_mode(about.st_mode) != FileType::RegularFile {
        return bad("not an ordinary file");
    }
    if rustix::fs::fcntl_getfl(&file)? & OFlags::RWMODE != OFlags::RDONLY {
        return bad("the file can be written");
    }
    match u64::try_from(about.st_size) {
        Ok(size) if size > 0 => Ok(size),
        _ => bad("the file is empty"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handoff;
    use crate::random::Random;
    use std::fs::{File, OpenOptions};

    #[test]
    fn names_cannot_mean_another_file() {
        for good in ["a.iso", "Debian 13.1 (amd64).ISO", "x_y-z+1.img"] {
            assert!(is_name(good), "{good}");
        }
        let long = format!("{}.iso", "a".repeat(NAME_MAX));
        for bad in [
            "",
            ".iso",
            "a",
            "a.txt",
            "../a.iso",
            "/a.iso",
            "a/b.iso",
            "a\0.iso",
            "a\n.iso",
            "-a.iso",
            "é.iso",
            "a.iso.part",
            "a.iso.info",
            &long,
        ] {
            assert!(!is_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn an_open_file_arrives_and_junk_does_not() {
        let (web, input) = handoff::pair().unwrap();
        let file = File::open("/proc/self/exe").unwrap();
        let image = ToDrive::Insert {
            image: Image::new("a.iso").unwrap(),
            cd: true,
        };
        send(&web, &image, Some(file.as_fd())).unwrap();
        let (m, got) = receive(&input).unwrap().unwrap();
        assert_eq!(m, image);
        assert!(check_file(got.unwrap()).unwrap() > 1000);
        // Without the file, with a file that nobody asked for, and nonsense.
        send(&web, &image, None).unwrap();
        assert!(receive(&input).is_err());
        let eject = ToDrive::Eject { force: true };
        send(&web, &eject, None).unwrap();
        assert_eq!(receive(&input).unwrap().unwrap().0, eject);
        send(&web, &eject, Some(file.as_fd())).unwrap();
        assert!(receive(&input).is_err());
        let mut random = Random::new(5);
        for _ in 0..20_000 {
            let bytes = random.nearly(2, NAME_MAX as u64 + 20);
            if bytes.is_empty() {
                continue;
            }
            rustix::net::send(&web, &bytes, SendFlags::empty()).unwrap();
            if let Ok(m) = receive(&input) {
                assert!(
                    matches!(m, Some((ToDrive::Eject { .. }, None))),
                    "{bytes:?}"
                );
            }
        }
        drop(web);
        assert!(receive(&input).unwrap().is_none());
    }

    #[test]
    fn the_state_of_the_drive_survives_the_way() {
        let (web, drive) = handoff::pair().unwrap();
        for inserted in [None, Some(true), Some(false)] {
            for problem in [None, Some(Problem::Image), Some(Problem::Locked)] {
                let state = DriveState {
                    inserted: inserted.map(|cd| (Image::new("a.iso").unwrap(), cd)),
                    problem,
                    cd_limit: CD_LIMIT,
                    can_force: problem.is_some(),
                };
                send_state(&drive, &state).unwrap();
                assert_eq!(receive_state(&web).unwrap(), Some(state));
            }
        }
        let mut random = Random::new(6);
        for _ in 0..20_000 {
            let bytes = random.nearly(4, NAME_MAX as u64 + 20);
            if !bytes.is_empty() {
                rustix::net::send(&drive, &bytes, SendFlags::empty()).unwrap();
                let _ = receive_state(&web);
            }
        }
    }

    #[test]
    fn only_ordinary_files_for_reading_are_images() {
        let path = std::env::temp_dir().join(format!("gluur-media-{}", std::process::id()));
        let open = || File::open(&path).unwrap();
        File::create(&path).unwrap();
        assert!(check_file(open()).is_err(), "empty");
        std::fs::write(&path, "12").unwrap();
        assert_eq!(check_file(open()).unwrap(), 2);
        let write = OpenOptions::new().read(true).write(true).open(&path);
        assert!(check_file(write.unwrap()).is_err());
        std::fs::remove_file(&path).unwrap();
        for other in ["/dev/zero", "/"] {
            assert!(check_file(File::open(other).unwrap()).is_err(), "{other}");
        }
        assert!(check_file(handoff::pair().unwrap().0).is_err());
    }
}
