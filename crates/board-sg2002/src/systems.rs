//! The two systems on the card of a NanoKVM, with our own boot loader and partitions.
//!
//! Before anything is written, the partitions are compared with what we expect. A card with another layout never gets a system from us.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{FileExt, FileTypeExt, MetadataExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use gluur_core::board::{How, Mark, Slot, Start, TwoSystems};
use gluur_core::mark;

/// Everything here counts in these, whatever the card uses.
const SECTOR: u64 = 512;
/// The sectors of the two copies of the mark.
const MARKS: [u64; 2] = [0x18000, 0x18400];

/// A partition that we may write to.
struct Expected {
    number: u32,
    /// `None`: only its size is known.
    start: Option<u64>,
    size: u64,
}

const fn kernel(number: u32, start: u64) -> Expected {
    Expected {
        number,
        start: Some(start),
        size: 0x8000,
    }
}

const fn system(number: u32) -> Expected {
    Expected {
        number,
        start: None,
        size: 0x8_0000,
    }
}

/// The kernel and the rest of system A, and then of B.
const PARTS: [[Expected; 2]; 2] = [
    [kernel(5, 0x9_9000), system(2)],
    [kernel(6, 0xa_1000), system(7)],
];

/// Where to find what the system gives us.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    /// The whole card. Its partitions have the same name with `p` and a number.
    pub disk: PathBuf,
    /// A file with the version of the system that runs.
    pub version: PathBuf,
    /// A program that restarts the device in order, and by force if that takes too long. It gets no arguments.
    pub restart: PathBuf,
    /// We make this file when the system on trial stays. Without it, a guard outside of the server restarts the device.
    pub stays: PathBuf,
}

impl Default for Card {
    fn default() -> Self {
        Card {
            disk: "/dev/mmcblk0".into(),
            version: "/etc/gluur-system-version".into(),
            restart: "/sbin/reboot".into(),
            stays: "/run/gluur-system-stays".into(),
        }
    }
}

/// What the kernel says about a partition.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Part {
    number: u32,
    start: u64,
    size: u64,
    /// Like `179:5`.
    device: String,
}

pub struct CardSystems {
    card: Card,
    /// `/sys/class/block`
    known: PathBuf,
    start: Start,
    /// How long a restart may take.
    patience: Duration,
}

/// The two systems, or `None` if this card has only one.
pub fn systems(card: &Card) -> Option<io::Result<CardSystems>> {
    let line = fs::read_to_string("/proc/cmdline");
    open(card, &line.unwrap_or_default(), "/sys/class/block".into())
}

fn open(card: &Card, line: &str, known: PathBuf) -> Option<io::Result<CardSystems>> {
    // An older boot loader does not say this.
    let start = started(line)?;
    let s = start.map(|start| CardSystems {
        card: card.clone(),
        known,
        start,
        patience: Duration::from_secs(180),
    });
    let s = match s {
        Ok(s) => s,
        Err(e) => return Some(Err(e)),
    };
    match s.places() {
        Ok(_) => Some(Ok(s)),
        Err(e) => {
            gluur_core::log!("start: only the server can be updated: {e}");
            None
        }
    }
}

/// What our boot loader tells the kernel. `None`: it does not know two systems.
fn started(line: &str) -> Option<io::Result<Start>> {
    let get = |name| {
        let all = line.split_ascii_whitespace();
        let mut all = all.filter_map(|w| w.split_once('=').filter(|(n, _)| *n == name));
        all.next().map(|(_, v)| all.next().is_none().then_some(v))
    };
    let slot = get("gluur.system")?;
    let start = slot.and_then(Slot::from_name).and_then(|running| {
        let how = How::from_name(get("gluur.start")??)?;
        Some(Start { running, how })
    });
    Some(start.ok_or_else(|| other("the boot loader does not say clearly which system runs")))
}

fn other(text: impl Into<String>) -> io::Error {
    io::Error::other(text.into())
}

fn at<T>(path: &Path, r: io::Result<T>) -> io::Result<T> {
    r.map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", path.display())))
}

/// The places of both systems among the partitions of the card, if everything is as it should be.
fn check(parts: &[Part]) -> Result<[[Part; 2]; 2], String> {
    let find = |e: &Expected| {
        let p = parts.iter().find(|p| p.number == e.number);
        let p = p.ok_or_else(|| format!("the card has no partition {}", e.number))?;
        if p.size != e.size || e.start.is_some_and(|s| s != p.start) {
            return Err(format!("partition {} is not the expected one", e.number));
        }
        // So a mistake in one of them cannot reach another one.
        let end = p.start.saturating_add(p.size);
        let mut others = parts.iter().filter(|o| o.number != p.number);
        if others.any(|o| o.start < end && p.start < o.start.saturating_add(o.size)) {
            return Err(format!("partition {} overlaps another one", e.number));
        }
        Ok(p.clone())
    };
    let [[ak, a], [bk, b]] = &PARTS;
    let all = [[find(ak)?, find(a)?], [find(bk)?, find(b)?]];
    let is_in = |p: &Part, m: &u64| (p.start..p.start.saturating_add(p.size)).contains(m);
    if parts.iter().any(|p| MARKS.iter().any(|m| is_in(p, m))) {
        return Err("the mark would be in a partition".into());
    }
    Ok(all)
}

/// Whether this open file is that device of the kernel, and not something else with its name.
fn is_device(file: &File, device: &str) -> io::Result<bool> {
    let m = file.metadata()?;
    if cfg!(test) {
        return Ok(m.is_file());
    }
    let (major, minor) = (rustix::fs::major(m.rdev()), rustix::fs::minor(m.rdev()));
    Ok(m.file_type().is_block_device() && format!("{major}:{minor}") == device)
}

impl CardSystems {
    fn name(&self) -> io::Result<&str> {
        let name = self.card.disk.file_name().and_then(|n| n.to_str());
        name.ok_or_else(|| other("the card has no name"))
    }

    fn places(&self) -> io::Result<[[Part; 2]; 2]> {
        let folder = self.known.join(self.name()?);
        let mut parts = Vec::new();
        for e in at(&folder, fs::read_dir(&folder))? {
            let path = e?.path();
            // The other folders are not partitions.
            if !path.join("partition").exists() {
                continue;
            }
            let get = |name| -> io::Result<String> {
                Ok(fs::read_to_string(path.join(name))?.trim().to_owned())
            };
            let number = |name| get(name)?.parse::<u64>().map_err(io::Error::other);
            parts.push(Part {
                number: number("partition")?.try_into().map_err(io::Error::other)?,
                start: number("start")?,
                size: number("size")?,
                device: get("dev")?,
            });
        }
        check(&parts).map_err(other)
    }

    fn open_disk(&self, write: bool) -> io::Result<File> {
        let path = &self.card.disk;
        let device = self.known.join(self.name()?).join("dev");
        let device = at(&device, fs::read_to_string(&device))?;
        let file = at(path, OpenOptions::new().read(true).write(write).open(path))?;
        if !is_device(&file, device.trim())? {
            return Err(other(format!("{} is not the card", path.display())));
        }
        Ok(file)
    }

    /// Opens a partition that nothing else uses.
    fn open_part(&self, part: &Part) -> io::Result<File> {
        let path = PathBuf::from(format!("{}p{}", self.card.disk.display(), part.number));
        let mut o = OpenOptions::new();
        // For a device, this fails when it is mounted.
        let o = o.read(true).write(true);
        let file = at(
            &path,
            o.custom_flags(rustix::fs::OFlags::EXCL.bits() as i32)
                .open(&path),
        )?;
        if !is_device(&file, &part.device)? {
            return Err(other(format!("{} is not that partition", path.display())));
        }
        Ok(file)
    }
}

fn read_copy(disk: &File, copy: usize) -> io::Result<[u8; mark::SIZE]> {
    let mut data = [0; mark::SIZE];
    disk.read_exact_at(&mut data, MARKS[copy] * SECTOR)?;
    Ok(data)
}

/// The next read of this copy comes from the card, and not from what the memory has of it. The kernel drops only whole pages of the memory, so
/// this names one, and both copies are at the beginning of theirs.
fn forget(disk: &File, copy: usize) -> io::Result<()> {
    let page = std::num::NonZeroU64::new(rustix::param::page_size() as u64);
    rustix::fs::fadvise(
        disk,
        MARKS[copy] * SECTOR,
        page,
        rustix::fs::Advice::DontNeed,
    )?;
    Ok(())
}

/// One that cannot be read is damaged, also for the boot loader. If neither can be read, that is the problem.
fn copies(disk: &File) -> io::Result<[Option<mark::Copy>; 2]> {
    // After a write that failed, the memory can have a mark that the card does not have.
    forget(disk, 0)?;
    forget(disk, 1)?;
    match [0, 1].map(|c| read_copy(disk, c)) {
        [Err(e), Err(_)] => Err(e),
        both => Ok(both.map(|r| mark::read(&r.ok()?))),
    }
}

fn write_copy(disk: &File, copy: usize, data: &[u8; mark::SIZE]) -> io::Result<()> {
    disk.write_all_at(data, MARKS[copy] * SECTOR)?;
    disk.sync_all()?;
    forget(disk, copy)?;
    if read_copy(disk, copy)? != *data {
        return Err(other("the card did not store the mark"));
    }
    Ok(())
}

impl TwoSystems for CardSystems {
    fn start(&self) -> Start {
        self.start
    }

    fn version(&self) -> io::Result<String> {
        let path = &self.card.version;
        let mut text = String::new();
        at(path, File::open(path))?
            .take(100)
            .read_to_string(&mut text)?;
        Ok(text)
    }

    fn mark(&self) -> io::Result<Mark> {
        let all = copies(&self.open_disk(false)?)?;
        let newest = mark::newest(&all).and_then(|n| all[n]);
        let damaged = || io::Error::new(io::ErrorKind::InvalidData, "the mark is damaged");
        newest.map(|c| c.1).ok_or_else(damaged)
    }

    fn set_mark(&mut self, new: Mark) -> io::Result<()> {
        self.places()?;
        let disk = self.open_disk(true)?;
        for (copy, data) in mark::writes(&copies(&disk)?, new) {
            write_copy(&disk, copy, &data)?;
        }
        Ok(())
    }

    fn open_other(&self) -> io::Result<[File; 2]> {
        let [a, b] = self.places()?;
        let [kernel, system] = match self.start.running.other() {
            Slot::A => a,
            Slot::B => b,
        };
        // The system first: if that one is in use, its kernel is too.
        let system = self.open_part(&system)?;
        Ok([self.open_part(&kernel)?, system])
    }

    fn stays(&mut self) -> io::Result<()> {
        let path = &self.card.stays;
        at(
            path,
            File::create(path).and_then(|mut f| f.write_all(b"stays\n")),
        )
    }

    fn restart(&mut self) -> io::Result<()> {
        let end = Instant::now() + self.patience;
        let path = &self.card.restart;
        let mut c = Command::new(path);
        c.env_clear().env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin");
        // It must go on when somebody ends all of our processes.
        c.stdin(Stdio::null()).process_group(0);
        let mut child = at(path, c.spawn())?;
        loop {
            if let Some(s) = child.try_wait()?
                && !s.success()
            {
                return Err(other(format!("{}: {s}", path.display())));
            }
            if Instant::now() > end {
                return Err(other("the device does not restart"));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// The size of the test card: past the kernel of B.
    const END: u64 = 0xa_9000;

    fn part(number: u32, start: u64, size: u64) -> Part {
        Part {
            number,
            start,
            size,
            device: format!("179:{number}"),
        }
    }

    fn good() -> Vec<Part> {
        vec![
            part(1, 0x800, 0x10000),
            part(2, 0x19000, 0x80000),
            part(5, 0x99000, 0x8000),
            part(6, 0xa1000, 0x8000),
            part(7, 0xa9800, 0x80000),
            part(8, 0x12a000, 0x20000),
            part(9, 0x14a800, 0x1000),
        ]
    }

    /// Files in place of the card and of what the kernel says about it.
    struct Fake(PathBuf);

    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    impl Fake {
        fn new(parts: &[Part]) -> Self {
            use std::sync::atomic::{AtomicU32, Ordering};
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let name = format!(
                "gluur-card-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            );
            let f = Fake(std::env::temp_dir().join(name));
            let sys = f.0.join("sys/mmcblk0");
            fs::create_dir_all(sys.join("queue")).unwrap();
            fs::write(sys.join("dev"), "179:0\n").unwrap();
            File::create(f.0.join("mmcblk0"))
                .unwrap()
                .set_len(END * SECTOR)
                .unwrap();
            for p in parts {
                let folder = sys.join(format!("mmcblk0p{}", p.number));
                fs::create_dir(&folder).unwrap();
                for (name, value) in [
                    ("partition", p.number.to_string()),
                    ("start", p.start.to_string()),
                    ("size", p.size.to_string()),
                    ("dev", p.device.clone()),
                ] {
                    fs::write(folder.join(name), value + "\n").unwrap();
                }
                let file = f.0.join(format!("mmcblk0p{}", p.number));
                File::create(file)
                    .unwrap()
                    .set_len(p.size * SECTOR)
                    .unwrap();
            }
            f
        }

        fn card(&self) -> Card {
            Card {
                disk: self.0.join("mmcblk0"),
                version: self.0.join("version"),
                restart: self.0.join("restart"),
                stays: self.0.join("stays"),
            }
        }

        fn open(&self, line: &str) -> Option<io::Result<CardSystems>> {
            open(&self.card(), line, self.0.join("sys"))
        }

        fn systems(&self, start: &str) -> CardSystems {
            self.open(&format!("root=x {start} quiet\n"))
                .unwrap()
                .unwrap()
        }

        fn put(&self, copy: usize, data: &[u8]) {
            let f = OpenOptions::new().write(true).open(self.0.join("mmcblk0"));
            f.unwrap().write_all_at(data, MARKS[copy] * SECTOR).unwrap();
        }

        fn get(&self, copy: usize) -> Option<mark::Copy> {
            let f = File::open(self.0.join("mmcblk0")).unwrap();
            mark::read(&read_copy(&f, copy).unwrap())
        }

        fn script(&self, text: &str) {
            let path = self.0.join("restart");
            fs::write(&path, format!("#!/bin/sh\n{text}\n")).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    const KEPT_A: &str = "gluur.system=a gluur.start=kept";

    #[test]
    fn the_boot_loader_says_which_system_runs() {
        let line = |l: &str| started(l).map(|r| r.map(|s| (s.running, s.how)).ok());
        assert_eq!(line(""), None);
        assert_eq!(
            line("root=/dev/mmcblk0p2 xgluur.system=a gluur.start=kept"),
            None
        );
        for (slot, a) in [("a", Slot::A), ("b", Slot::B)] {
            for how in How::ALL {
                let l = format!(
                    "console=ttyS0 gluur.start={} gluur.system={slot}\n",
                    how.name()
                );
                assert_eq!(line(&l), Some(Some((a, how))));
            }
        }
        for bad in [
            "gluur.system=a",
            "gluur.system=c gluur.start=kept",
            "gluur.system= gluur.start=kept",
            "gluur.system=a gluur.start=maybe",
            "gluur.system=a gluur.system=b gluur.start=kept",
            "gluur.system=a gluur.system=a gluur.start=kept",
            "gluur.system=a gluur.start=kept gluur.start=trial",
        ] {
            assert_eq!(line(bad), Some(None), "{bad}");
        }
    }

    #[test]
    fn a_card_with_other_partitions_gets_no_system() {
        assert!(check(&good()).is_ok());
        for number in [2, 5, 6, 7] {
            let without: Vec<_> = good().into_iter().filter(|p| p.number != number).collect();
            assert!(check(&without).is_err());
            for change in [
                |p: &mut Part| p.size -= 1,
                |p: &mut Part| p.size += 1,
                |p: &mut Part| p.size = u64::MAX,
            ] {
                let mut parts = good();
                change(parts.iter_mut().find(|p| p.number == number).unwrap());
                assert!(check(&parts).is_err(), "{number}");
            }
        }
        for number in [5, 6] {
            for by in [-1, 1] {
                let mut parts = good();
                let p = parts.iter_mut().find(|p| p.number == number).unwrap();
                p.start = p.start.wrapping_add_signed(by);
                assert!(check(&parts).is_err(), "{number}");
            }
        }
        for extra in [
            part(3, 0x18000, 1),
            part(3, 0x18400, 1),
            part(3, 0x17000, u64::MAX),
            part(3, 0xa8fff, 1),
            part(3, 0x19000, 1),
        ] {
            let mut parts = good();
            parts.push(extra);
            assert!(check(&parts).is_err());
        }
        // Then only the server can be updated, and that is no error.
        let mut old = good();
        old.truncate(2);
        let f = Fake::new(&old);
        assert!(f.open(KEPT_A).is_none());
        let f = Fake::new(&good());
        assert!(f.open("quiet").is_none());
        assert!(f.open("gluur.system=a").unwrap().is_err());
        assert!(f.open(KEPT_A).unwrap().is_ok());
        // It is looked at again before each write.
        let mut s = f.systems(KEPT_A);
        let new = Mark {
            kept: Slot::A,
            once: true,
        };
        s.set_mark(new).unwrap();
        fs::write(f.0.join("sys/mmcblk0/mmcblk0p6/start"), "1\n").unwrap();
        assert!(s.set_mark(new).is_err() && s.open_other().is_err());
        assert_eq!(f.get(0), Some((1, new)));
        assert_eq!(f.get(1), None);
    }

    #[test]
    fn the_mark_goes_to_the_copy_that_does_not_count() {
        let f = Fake::new(&good());
        let mut s = f.systems(KEPT_A);
        assert_eq!(s.mark().unwrap_err().kind(), io::ErrorKind::InvalidData);
        let m = |kept, once| Mark { kept, once };
        let all = [
            m(Slot::A, false),
            m(Slot::A, true),
            m(Slot::B, false),
            m(Slot::B, true),
        ];
        for (i, new) in all.into_iter().enumerate() {
            s.set_mark(new).unwrap();
            assert_eq!(s.mark().unwrap(), new);
            assert_eq!(f.get(i % 2), Some((i as u32 + 1, new)));
        }
        assert_eq!(f.get(0), Some((3, all[2])));
        // The newer one is damaged: the older one counts, and the next one replaces the damage.
        f.put(1, b"torn");
        assert_eq!(s.mark().unwrap(), all[2]);
        s.set_mark(all[0]).unwrap();
        assert_eq!((f.get(0), f.get(1)), (Some((3, all[2])), Some((4, all[0]))));
        // At the largest number.
        f.put(0, &mark::text(u32::MAX, all[3]));
        assert_eq!(s.mark().unwrap(), all[3]);
        s.set_mark(all[2]).unwrap();
        assert_eq!((f.get(0), f.get(1)), (Some((2, all[2])), Some((1, all[2]))));
        // Nothing else on the card changed.
        let disk = File::open(f.0.join("mmcblk0")).unwrap();
        for sector in [MARKS[0] - 1, MARKS[0] + 1, MARKS[1] - 1, MARKS[1] + 1] {
            let mut data = [1; 512];
            disk.read_exact_at(&mut data, sector * SECTOR).unwrap();
            assert_eq!(data, [0; 512]);
        }
        // A card that ends before the mark.
        OpenOptions::new()
            .write(true)
            .open(f.0.join("mmcblk0"))
            .unwrap()
            .set_len(1000)
            .unwrap();
        assert!(s.mark().is_err() && s.set_mark(all[0]).is_err());
    }

    #[test]
    fn only_the_places_of_the_system_that_does_not_run_are_opened() {
        let f = Fake::new(&good());
        for (start, [kernel, system]) in [
            ("a gluur.start=kept", [6, 7]),
            ("b gluur.start=other", [5, 2]),
        ] {
            let s = f.systems(&format!("gluur.system={start}"));
            let files = s.open_other().unwrap();
            for (file, number) in files.iter().zip([kernel, system]) {
                let is = fs::metadata(f.0.join(format!("mmcblk0p{number}"))).unwrap();
                assert_eq!(file.metadata().unwrap().ino(), is.ino());
            }
        }
        fs::remove_file(f.0.join("mmcblk0p7")).unwrap();
        assert!(f.systems(KEPT_A).open_other().is_err());
    }

    #[test]
    fn a_restart_that_does_not_happen_is_an_error() {
        let f = Fake::new(&good());
        let mut s = f.systems(KEPT_A);
        s.patience = Duration::from_millis(500);
        assert!(s.restart().is_err(), "there is no program");
        f.script("exit 3");
        assert!(s.restart().unwrap_err().to_string().contains('3'));
        for script in ["exit 0", "exec sleep 2"] {
            f.script(script);
            let start = Instant::now();
            assert!(s.restart().is_err());
            assert!(start.elapsed() >= s.patience, "it does not return before");
        }
    }

    #[test]
    fn the_version_and_the_guard_are_files() {
        let f = Fake::new(&good());
        let mut s = f.systems(KEPT_A);
        assert!(s.version().is_err());
        fs::write(f.0.join("version"), "1.2.3\n").unwrap();
        assert_eq!(s.version().unwrap(), "1.2.3\n");
        s.stays().unwrap();
        s.stays().unwrap();
        assert!(f.0.join("stays").exists());
    }
}
