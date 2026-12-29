//! Finds the device of the server on this computer, and takes its keyboard and mice for this test alone.
//!
//! This computer may be in use. So everything is found below the one USB device with the wanted numbers, a file is used only if it is
//! the device that the kernel names there, and nothing is typed before all input devices are taken.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

use rustix::ioctl::IntegerSetter;

/// `input_event` of a 64-bit Linux: time, type, code, value.
pub type Event = (u16, u16, i32);
pub const KEY: u16 = 1;
pub const RELATIVE: u16 = 2;
pub const ABSOLUTE: u16 = 3;

/// The keyboard and two mice.
pub const INPUTS: usize = 3;

pub enum Fault {
    /// Perhaps the computer is not ready with it.
    NotYet(String),
    /// Nothing may be typed.
    Refused(String),
}

fn text(p: PathBuf) -> Option<String> {
    Some(std::fs::read_to_string(p).ok()?.trim().to_owned())
}

fn entries(folder: PathBuf) -> impl Iterator<Item = (String, PathBuf)> {
    let all = std::fs::read_dir(folder).into_iter().flatten().flatten();
    all.filter_map(|e| Some((e.file_name().into_string().ok()?, e.path())))
}

/// What the kernel says about the devices. Not `/sys` in the tests.
pub struct Computer {
    pub sys: PathBuf,
    /// `vendor:product`, in small letters.
    pub id: String,
}

impl Computer {
    pub fn new(id: &str) -> Option<Computer> {
        let good = |s: &str| s.len() == 4 && s.bytes().all(|b| b.is_ascii_hexdigit());
        let (v, p) = id.split_once(':')?;
        (good(v) && good(p)).then(|| Computer {
            sys: "/sys".into(),
            id: id.to_ascii_lowercase(),
        })
    }

    /// The folder of the one device with these numbers that also says it is ours: others may use the same numbers for their tests.
    pub fn usb(&self) -> Result<PathBuf, String> {
        let mut found = Vec::new();
        for (_, p) in entries(self.sys.join("bus/usb/devices")) {
            let id = |f| text(p.join(f)).unwrap_or_default();
            if format!("{}:{}", id("idVendor"), id("idProduct")) == self.id {
                found.push(p);
            }
        }
        let [one] = &found[..] else {
            return Err(format!("{} USB devices are {}", found.len(), self.id));
        };
        let maker = text(one.join("manufacturer")).unwrap_or_default();
        if maker != "Gluur" {
            return Err(format!("the USB device {} is from \"{maker}\"", self.id));
        }
        one.canonicalize().map_err(|e| e.to_string())
    }

    /// The names in this class that belong to our device.
    fn below(&self, class: &str, kind: &str) -> Vec<String> {
        let Ok(usb) = self.usb() else {
            return Vec::new();
        };
        let ours = |p: &Path| p.canonicalize().is_ok_and(|p| p.starts_with(&usb));
        let all = entries(self.sys.join(class));
        let mut names: Vec<String> = all
            .filter(|(name, p)| name.starts_with(kind) && ours(p))
            .map(|(name, _)| name)
            .collect();
        names.sort();
        names
    }

    pub fn inputs(&self) -> Vec<String> {
        self.below("class/input", "event")
    }

    /// Lights Caps Lock on the keyboard of the server, as a computer does that has switched it on or off. The kernel sends it only when it
    /// is another state than before.
    pub fn caps(&self, on: bool) -> std::io::Result<()> {
        // From linux/input-event-codes.h: EV_LED, LED_CAPSL, and the end of an event.
        const LED: u16 = 0x11;
        const CAPS: u16 = 1;
        for name in self.inputs() {
            let has = self
                .sys
                .join("class/input")
                .join(&name)
                .join("device/capabilities/led");
            if text(has).is_none_or(|t| t == "0") {
                continue;
            }
            let node = format!("/dev/input/{name}");
            self.open("class/input", &name, &node, false)?;
            let mut events = [0; 48];
            events[16..18].copy_from_slice(&LED.to_le_bytes());
            events[18..20].copy_from_slice(&CAPS.to_le_bytes());
            events[20] = on.into();
            return OpenOptions::new()
                .write(true)
                .open(node)?
                .write_all(&events);
        }
        Err(std::io::Error::other("no keyboard with lights"))
    }

    /// Our disk or CD drive.
    pub fn drive(&self, cd: bool) -> Option<String> {
        let mut all = self.below("block", if cd { "sr" } else { "sd" });
        (all.len() == 1).then(|| all.remove(0))
    }

    fn open(&self, class: &str, name: &str, node: &str, block: bool) -> std::io::Result<File> {
        let nonblock = rustix::fs::OFlags::NONBLOCK.bits() as i32;
        let flags = if block { nonblock } else { 0 };
        let f = OpenOptions::new()
            .read(true)
            .custom_flags(flags)
            .open(node)?;
        let m = f.metadata()?;
        let is = format!(
            "{}:{}",
            rustix::fs::major(m.rdev()),
            rustix::fs::minor(m.rdev())
        );
        let kind = m.file_type();
        let right = if block {
            kind.is_block_device()
        } else {
            kind.is_char_device()
        };
        if right && text(self.sys.join(class).join(name).join("dev")) == Some(is) {
            Ok(f)
        } else {
            Err(std::io::Error::other(format!("{node} is another device")))
        }
    }

    /// Opens our drive for reading. With `button` also without a disk in it.
    pub fn open_drive(&self, cd: bool, button: bool) -> std::io::Result<File> {
        let name = self.drive(cd).ok_or(std::io::ErrorKind::NotFound)?;
        let node = format!("/dev/{name}");
        let f = self.open("block", &name, &node, true)?;
        if button {
            return Ok(f);
        }
        // Now that it is known to be ours: this one locks the drive and fails without a disk.
        File::open(node)
    }

    /// As the button of the drive does. Linux locks each CD by itself (`udev`), so unlock it first.
    #[allow(unsafe_code)]
    pub fn eject(&self) -> std::io::Result<()> {
        let f = self.open_drive(true, true)?;
        // SAFETY: CDROM_LOCKDOOR from linux/cdrom.h takes a number and not an address.
        unsafe { rustix::ioctl::ioctl(&f, IntegerSetter::<0x5329>::new_usize(0))? };
        // SAFETY: see `Eject`.
        match unsafe { rustix::ioctl::ioctl(&f, Eject)? } {
            0 => Ok(()),
            n => Err(std::io::Error::other(format!(
                "the drive refused it, result {n}"
            ))),
        }
    }

    /// Takes all input devices of the server. If one cannot be had, all are given back.
    #[allow(unsafe_code)]
    pub fn take(&self) -> Result<Taken, Fault> {
        self.usb().map_err(Fault::NotYet)?;
        let names = self.inputs();
        if names.len() != INPUTS {
            let text = format!("{} input devices, and not {INPUTS}", names.len());
            return Err(Fault::NotYet(text));
        }
        let mut files = Vec::new();
        for name in &names {
            let node = format!("/dev/input/{name}");
            let f = self.open("class/input", name, &node, false);
            let f = f.map_err(|e| Fault::NotYet(format!("{node}: {e}")))?;
            // SAFETY: EVIOCGRAB from linux/input.h takes a number and not an address.
            let taken =
                unsafe { rustix::ioctl::ioctl(&f, IntegerSetter::<0x4004_4590>::new_usize(1)) };
            taken.map_err(|e| Fault::Refused(format!("{node} cannot be taken: {e}")))?;
            files.push(f);
        }
        if self.inputs() != names {
            return Err(Fault::NotYet("the input devices change".into()));
        }
        Ok(Taken { names, files })
    }
}

/// No other program and not the console hears of these any more, until they are closed.
pub struct Taken {
    pub names: Vec<String>,
    files: Vec<File>,
}

/// How many are taken now, for all threads.
static HELD: AtomicUsize = AtomicUsize::new(0);
static LAST: AtomicU64 = AtomicU64::new(0);
/// The file that lets the computer use the device again.
/// CDROMEJECT from linux/cdrom.h. It has no argument. The kernel gives the result of the drive, and only 0 means that the CD is out.
struct Eject;

// SAFETY: the kernel gets no address, so it touches none of our memory.
#[allow(unsafe_code)]
unsafe impl rustix::ioctl::Ioctl for Eject {
    type Output = i32;
    const IS_MUTATING: bool = false;

    fn opcode(&self) -> rustix::ioctl::Opcode {
        0x5309
    }

    fn as_ptr(&mut self) -> *mut std::ffi::c_void {
        std::ptr::null_mut()
    }

    unsafe fn output_from_ptr(
        out: rustix::ioctl::IoctlOutput,
        _: *mut std::ffi::c_void,
    ) -> rustix::io::Result<i32> {
        Ok(out)
    }
}

pub static RESTORE: Mutex<Option<PathBuf>> = Mutex::new(None);

fn now() -> u64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

impl Taken {
    /// Reads them until the device is gone.
    pub fn follow(self) -> mpsc::Receiver<Event> {
        let (send, events) = mpsc::channel();
        HELD.fetch_add(self.files.len(), Ordering::SeqCst);
        for mut f in self.files {
            let send = send.clone();
            std::thread::spawn(move || {
                let mut b = [0; 24];
                while f.read_exact(&mut b).is_ok() {
                    LAST.store(now(), Ordering::SeqCst);
                    let short = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
                    let value = i32::from_le_bytes([b[20], b[21], b[22], b[23]]);
                    // 2 is a key that repeats by itself.
                    if [KEY, RELATIVE, ABSOLUTE].contains(&short(16))
                        && !(short(16) == KEY && value == 2)
                    {
                        let _ = send.send((short(16), short(18), value));
                    }
                }
                HELD.fetch_sub(1, Ordering::SeqCst);
            });
        }
        events
    }
}

/// Whether all input devices are still ours.
pub fn all_held() -> bool {
    HELD.load(Ordering::SeqCst) == INPUTS
}

/// Before this program ends, also after a mistake: nothing may be on its way when the input devices are given back.
pub fn leave() {
    if let Some(p) = RESTORE.lock().ok().and_then(|mut r| r.take()) {
        let _ = std::fs::write(p, "1");
    }
    let start = now();
    while HELD.load(Ordering::SeqCst) > 0
        && now() < LAST.load(Ordering::SeqCst).max(start) + 2000
        && now() < start + 60_000
    {
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    /// A computer in use: a keyboard, a disk and a sound device of its own, and ours behind a hub.
    fn computer(name: &str) -> Computer {
        let sys = std::env::temp_dir().join(format!("gluur-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&sys);
        let c = Computer {
            id: "1209:0001".into(),
            sys,
        };
        for class in ["bus/usb/devices", "class/input", "block"] {
            std::fs::create_dir_all(c.sys.join(class)).unwrap();
        }
        c.usb_device("usb1", "1d6b:0002", "Linux");
        c.usb_device("usb1/1-1", "2109:3431", "");
        c.usb_device("usb1/1-1/1-1.1", "046d:c31c", "Logitech");
        c.usb_device("usb1/1-1/1-1.12", "1209:0002", "Gluur");
        c.usb_device("usb1/1-1/1-1.2", "1209:0001", "Gluur");
        for (class, name, at) in [
            ("class/input", "event0", "usb1/1-1/1-1.1"),
            ("class/input", "event1", "platform"),
            ("class/input", "event2", "usb1/1-1/1-1.12"),
            ("class/input", "event3", "usb1/1-1/1-1.2/1-1.2:1.0/input"),
            ("class/input", "event10", "usb1/1-1/1-1.2/1-1.2:1.1/input"),
            ("class/input", "event11", "usb1/1-1/1-1.2/1-1.2:1.2/input"),
            ("class/input", "mouse0", "usb1/1-1/1-1.2/1-1.2:1.1/input"),
            ("block", "sda", "usb1/1-1/1-1.12"),
            ("block", "sdb", "usb1/1-1/1-1.2/1-1.2:1.3/host1"),
            ("block", "sr0", "platform"),
            ("block", "sr1", "usb1/1-1/1-1.2/1-1.2:1.3/host1"),
            ("block", "mmcblk0", "platform"),
        ] {
            let real = c.sys.join("devices").join(at).join(name);
            std::fs::create_dir_all(&real).unwrap();
            symlink(real, c.sys.join(class).join(name)).unwrap();
        }
        c
    }

    impl Computer {
        fn usb_device(&self, at: &str, id: &str, maker: &str) {
            let real = self.sys.join("devices").join(at);
            std::fs::create_dir_all(&real).unwrap();
            let (v, p) = id.split_once(':').unwrap();
            for (f, s) in [("idVendor", v), ("idProduct", p), ("manufacturer", maker)] {
                std::fs::write(real.join(f), format!("{s}\n")).unwrap();
            }
            let name = Path::new(at).file_name().unwrap();
            symlink(&real, self.sys.join("bus/usb/devices").join(name)).unwrap();
        }
    }

    impl Drop for Computer {
        fn drop(&mut self) {
            if self.sys.starts_with(std::env::temp_dir()) {
                let _ = std::fs::remove_dir_all(&self.sys);
            }
        }
    }

    #[test]
    fn only_what_belongs_to_the_device_with_these_numbers() {
        let c = computer("found");
        assert!(c.usb().unwrap().ends_with("usb1/1-1/1-1.2"));
        assert_eq!(c.inputs(), ["event10", "event11", "event3"]);
        assert_eq!(c.drive(false).as_deref(), Some("sdb"));
        assert_eq!(c.drive(true).as_deref(), Some("sr1"));
    }

    #[test]
    fn nothing_without_exactly_one_device_that_says_it_is_ours() {
        let mut c = computer("none");
        for id in ["1209:0003", "046d:c31c", "2109:3431"] {
            c.id = id.into();
            assert!(c.usb().is_err(), "{id}");
            assert!(c.inputs().is_empty() && c.drive(false).is_none(), "{id}");
            assert!(matches!(c.take(), Err(Fault::NotYet(_))), "{id}");
        }
        c.id = "1209:0001".into();
        c.usb_device("usb1/1-1/1-1.3", "1209:0001", "Gluur");
        assert!(c.usb().is_err() && c.inputs().is_empty());
    }

    #[test]
    fn a_file_that_is_another_device_is_not_used() {
        let c = computer("file");
        std::fs::write(c.sys.join("block/sdb/dev"), "8:16\n").unwrap();
        std::fs::write(c.sys.join("class/input/event3/dev"), "13:67\n").unwrap();
        for (class, name, block) in [("block", "sdb", true), ("class/input", "event3", false)] {
            let e = c.open(class, name, "/dev/null", block).unwrap_err();
            assert!(e.to_string().contains("another device"), "{e}");
        }
        std::fs::write(c.sys.join("class/input/event3/dev"), "1:3\n").unwrap();
        c.open("class/input", "event3", "/dev/null", false).unwrap();
    }

    #[test]
    fn numbers_are_checked() {
        assert!(Computer::new("1209:0001").is_some());
        for bad in ["", "1209", "1209:1", "12g9:0001", "1209:0001:"] {
            assert!(Computer::new(bad).is_none(), "{bad}");
        }
    }
}
