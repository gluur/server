//! A simulated device with two systems on its card, and the boot loader that chooses between them. Everything is a file in one folder.
//!
//! The form of the systems exists only here. The mark is the one of our boot loader, in a file of its own.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use gluur_core::board::{How, Mark, Slot, Start, TwoSystems};
use gluur_core::mark;

const KERNEL: &[u8] = b"KERNEL\n";
const SYSTEM: &[u8] = b"SYSTEM\n";
/// `SYSTEM`, the version in 64 bytes, the length and a checksum of the program.
const HEAD: usize = SYSTEM.len() + 64 + 8 + 8;

/// The size of the simulated places.
pub const PLACES: [u64; 2] = [1 << 20, 64 << 20];

fn checksum(data: &[u8]) -> [u8; 8] {
    let mut n = 0xcbf2_9ce4_8422_2325u64;
    for b in data {
        n = (n ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3);
    }
    n.to_le_bytes()
}

/// A kernel that starts.
pub fn kernel() -> Vec<u8> {
    [KERNEL, &[7; 50_000]].concat()
}

/// A system of which the server is this program.
pub fn image(version: &str, program: &[u8]) -> Vec<u8> {
    let mut out = SYSTEM.to_vec();
    out.extend(version.as_bytes());
    out.resize(SYSTEM.len() + 64, 0);
    out.extend((program.len() as u64).to_le_bytes());
    out.extend(checksum(program));
    out.extend(program);
    out
}

/// The version and the program in a system, if it is whole.
fn unpack(system: &Path) -> Option<(String, Vec<u8>)> {
    let mut f = File::open(system).ok()?;
    let mut head = [0; HEAD];
    f.read_exact(&mut head).ok()?;
    let rest = head.strip_prefix(SYSTEM)?;
    let version = std::str::from_utf8(&rest[..64]).ok()?;
    let length = u64::from_le_bytes(rest[64..72].try_into().ok()?);
    let mut program = Vec::new();
    f.take(length).read_to_end(&mut program).ok()?;
    let whole = program.len() as u64 == length && checksum(&program) == rest[72..];
    whole.then(|| (version.trim_end_matches('\0').to_owned(), program))
}

fn place(folder: &Path, slot: Slot, part: &str) -> PathBuf {
    folder.join(format!("{}.{part}", slot.name()))
}

fn put(path: &Path, data: &[u8], size: u64) -> io::Result<()> {
    let mut f = File::create(path)?;
    f.write_all(data)?;
    f.set_len(size)
}

/// Makes a card like a new one: A has this system, and B is empty.
pub fn make(folder: &Path, version: &str, program: &[u8]) -> io::Result<()> {
    let [k, s] = PLACES;
    put(&place(folder, Slot::A, "kernel"), &kernel(), k)?;
    put(
        &place(folder, Slot::A, "system"),
        &image(version, program),
        s,
    )?;
    put(&place(folder, Slot::B, "kernel"), b"", k)?;
    put(&place(folder, Slot::B, "system"), b"", s)?;
    write_mark(
        folder,
        Mark {
            kept: Slot::A,
            once: false,
        },
    )
}

/// The file with the mark, for tests that damage it.
pub fn mark_file(folder: &Path) -> PathBuf {
    folder.join("mark")
}

/// It is there after the server asked for a restart of the device.
pub fn restart_file(folder: &Path) -> PathBuf {
    folder.join("restart")
}

/// It is there after the server told the guard that the system stays.
pub fn stays_file(folder: &Path) -> PathBuf {
    folder.join("stays")
}

/// The server of the system that the boot loader started.
pub fn program_file(folder: &Path) -> PathBuf {
    folder.join("program")
}

/// While this file is there, the boot loader cannot write the mark.
pub fn stuck_file(folder: &Path) -> PathBuf {
    folder.join("stuck")
}

fn copies(folder: &Path) -> io::Result<[Option<mark::Copy>; 2]> {
    let mut data = fs::read(mark_file(folder)).or_else(|e| match e.kind() {
        io::ErrorKind::NotFound => Ok(Vec::new()),
        _ => Err(e),
    })?;
    data.resize(2 * mark::SIZE, 0);
    let (a, b) = data.split_at(mark::SIZE);
    Ok([mark::read(a), mark::read(b)])
}

fn write_mark(folder: &Path, new: Mark) -> io::Result<()> {
    let mut o = OpenOptions::new();
    let f = o.write(true).create(true).truncate(false);
    let f = f.open(mark_file(folder))?;
    for (place, data) in mark::writes(&copies(folder)?, new) {
        f.write_all_at(&data, (place * mark::SIZE) as u64)?;
        f.sync_all()?;
    }
    Ok(())
}

/// The power goes while the mark is written.
pub fn tear_mark(folder: &Path) -> io::Result<()> {
    let place = mark::newest(&copies(folder)?).map_or(0, |n| 1 - n);
    let f = OpenOptions::new().write(true).open(mark_file(folder))?;
    f.write_all_at(b"torn", (place * mark::SIZE) as u64)
}

fn read_mark(folder: &Path) -> io::Result<Mark> {
    let all = copies(folder)?;
    let newest = mark::newest(&all).and_then(|n| all[n]);
    let newest = newest.map(|c| c.1);
    newest.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "the mark is damaged"))
}

/// Does what the boot loader and the start of the kernel do. An error means that the device is dead, and only somebody with the card in
/// hand can help.
pub fn boot(folder: &Path) -> io::Result<Start> {
    let _ = fs::remove_file(restart_file(folder));
    let _ = fs::remove_file(stays_file(folder));
    loop {
        let mark = read_mark(folder).unwrap_or(Mark {
            kept: Slot::A,
            once: false,
        });
        let start = |running, how| Start { running, how };
        let kept = start(mark.kept, How::Kept);
        let once = Mark {
            once: false,
            ..mark
        };
        // If it cannot forget the trial, there is none, or it would come again and again.
        let trial = mark.once && !stuck_file(folder).exists() && write_mark(folder, once).is_ok();
        let order = if trial {
            [start(mark.kept.other(), How::Trial), kept]
        } else {
            [kept, start(mark.kept.other(), How::Other)]
        };
        let loads = |s: &Start| {
            let mut head = [0; KERNEL.len()];
            let f = File::open(place(folder, s.running, "kernel"));
            f.and_then(|mut f| f.read_exact(&mut head)).is_ok() && head[..] == *KERNEL
        };
        let Some(start) = order.into_iter().find(loads) else {
            return Err(io::Error::other("no kernel can be loaded"));
        };
        let Some((version, program)) = unpack(&place(folder, start.running, "system")) else {
            if start.how == How::Trial {
                // The kernel finds no system and stops, and the device restarts.
                continue;
            }
            return Err(io::Error::other("the system is broken"));
        };
        let file = program_file(folder);
        let _ = fs::remove_file(&file);
        let mut o = OpenOptions::new();
        let mut f = o.write(true).create_new(true).mode(0o755).open(&file)?;
        f.write_all(&program)?;
        fs::write(folder.join("version"), version)?;
        let text = format!("{} {}", start.running.name(), start.how.name());
        fs::write(folder.join("start"), text)?;
        return Ok(start);
    }
}

/// The card, as a system sees it that runs from it.
pub struct SimSystems {
    folder: PathBuf,
    start: Start,
}

impl SimSystems {
    pub fn open(folder: &Path) -> io::Result<Self> {
        let text = fs::read_to_string(folder.join("start"))?;
        let start = text.split_once(' ').and_then(|(slot, how)| {
            Some(Start {
                running: Slot::from_name(slot)?,
                how: How::from_name(how)?,
            })
        });
        Ok(SimSystems {
            folder: folder.to_owned(),
            start: start.ok_or_else(|| io::Error::other("no such system"))?,
        })
    }
}

impl TwoSystems for SimSystems {
    fn start(&self) -> Start {
        self.start
    }

    fn version(&self) -> io::Result<String> {
        fs::read_to_string(self.folder.join("version"))
    }

    fn mark(&self) -> io::Result<Mark> {
        read_mark(&self.folder)
    }

    fn set_mark(&mut self, mark: Mark) -> io::Result<()> {
        write_mark(&self.folder, mark)
    }

    fn open_other(&self) -> io::Result<[File; 2]> {
        let open = |part| {
            let path = place(&self.folder, self.start.running.other(), part);
            let mut f = OpenOptions::new().read(true).write(true).open(path)?;
            f.seek(SeekFrom::Start(0))?;
            io::Result::Ok(f)
        };
        Ok([open("kernel")?, open("system")?])
    }

    fn stays(&mut self) -> io::Result<()> {
        fs::write(stays_file(&self.folder), "")
    }

    fn restart(&mut self) -> io::Result<()> {
        fs::write(restart_file(&self.folder), "")
    }
}
