//! A simulated device with two systems on its card, and the boot loader that chooses between them. Everything is a file in one folder.
//!
//! The form of the mark and of the systems exists only here. A real board has its own.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use gluur_core::board::{Mark, Slot, Start, TwoSystems};

const KERNEL: &[u8] = b"KERNEL\n";
const SYSTEM: &[u8] = b"SYSTEM\n";
/// `SYSTEM`, the version in 64 bytes, the length and a checksum of the program.
const HEAD: usize = SYSTEM.len() + 64 + 8 + 8;
const MARK: &[u8] = b"GLUUR MARK\n";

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

/// The server of the system that the boot loader started.
pub fn program_file(folder: &Path) -> PathBuf {
    folder.join("program")
}

/// Each copy has a sector of its own.
const SECTOR: usize = 512;

/// The copies with their numbers, and `None` for a damaged one.
fn copies(folder: &Path) -> io::Result<[Option<(u32, Mark)>; 2]> {
    let mut data = fs::read(mark_file(folder)).or_else(|e| match e.kind() {
        io::ErrorKind::NotFound => Ok(Vec::new()),
        _ => Err(e),
    })?;
    data.resize(2 * SECTOR, 0);
    let read = |at: usize| {
        let data = &data[at..at + SECTOR];
        let n = MARK.len() + 6;
        let good = data.starts_with(MARK) && checksum(&data[..n]) == data[n..n + 8];
        let rest = &data[MARK.len()..n];
        let kept = [Slot::A, Slot::B][usize::from(rest[4] == 1)];
        let once = rest[5] == 1;
        let number = u32::from_le_bytes(rest[..4].try_into().ok()?);
        good.then_some((number, Mark { kept, once }))
    };
    Ok([read(0), read(SECTOR)])
}

/// Replaces the older or damaged copy, so that the other one stays whole until this one is.
fn write_mark(folder: &Path, mark: Mark) -> io::Result<()> {
    let numbers = copies(folder)?.map(|c| c.map(|c| c.0));
    let place = usize::from(numbers[1] < numbers[0]);
    let number = numbers.into_iter().flatten().max().unwrap_or(0) + 1;
    let mut data = MARK.to_vec();
    data.extend(number.to_le_bytes());
    data.extend([mark.kept as u8, mark.once.into()]);
    data.extend(checksum(&data));
    data.resize(SECTOR, 0);
    let mut o = OpenOptions::new();
    let f = o.write(true).create(true).truncate(false);
    let f = f.open(mark_file(folder))?;
    f.write_all_at(&data, (place * SECTOR) as u64)?;
    f.sync_all()
}

/// The power goes while the mark is written.
pub fn tear_mark(folder: &Path) -> io::Result<()> {
    let numbers = copies(folder)?.map(|c| c.map(|c| c.0));
    let place = usize::from(numbers[1] < numbers[0]);
    let f = OpenOptions::new().write(true).open(mark_file(folder))?;
    f.write_all_at(b"torn", (place * SECTOR) as u64)
}

fn read_mark(folder: &Path) -> io::Result<Mark> {
    let newest = copies(folder)?.into_iter().flatten().max_by_key(|c| c.0);
    let newest = newest.map(|c| c.1);
    newest.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "the mark is damaged"))
}

/// Does what the boot loader and the start of the kernel do. An error means that the device is dead, and only somebody with the card in
/// hand can help.
pub fn boot(folder: &Path) -> io::Result<Start> {
    let _ = fs::remove_file(restart_file(folder));
    loop {
        let mark = read_mark(folder).unwrap_or(Mark {
            kept: Slot::A,
            once: false,
        });
        let kept = Start {
            running: mark.kept,
            trial: false,
        };
        let other = Start {
            running: mark.kept.other(),
            trial: mark.once,
        };
        if mark.once {
            write_mark(
                folder,
                Mark {
                    once: false,
                    ..mark
                },
            )?;
        }
        let order = if mark.once {
            [other, kept]
        } else {
            [kept, other]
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
            if start.trial {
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
        let trial = if start.trial { " trial" } else { "" };
        let text = format!("{}{trial}", start.running.name());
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
        let (slot, trial) = match text.strip_suffix(" trial") {
            Some(s) => (s, true),
            None => (&text[..], false),
        };
        let running = Slot::from_name(slot).ok_or_else(|| io::Error::other("no such system"))?;
        Ok(SimSystems {
            folder: folder.to_owned(),
            start: Start { running, trial },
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

    fn restart(&mut self) -> io::Result<()> {
        fs::write(restart_file(&self.folder), "")
    }
}
