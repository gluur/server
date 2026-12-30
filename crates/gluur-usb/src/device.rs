//! Defines the USB device through configfs, and opens its keyboard and mice.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{FileExt, FileTypeExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::str::FromStr;

use gluur_core::power::Usb;
use gluur_core::usb_speed::Speed;
use rustix::fs::OFlags;

use crate::hid::{Bus, Hid, Node, Tuning};
use crate::reports;
use crate::speed::{self, SpeedFiles};

/// Vendor and product number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Id {
    pub vendor: u16,
    pub product: u16,
}

impl Default for Id {
    fn default() -> Self {
        Id {
            vendor: 0x1d6b,
            product: 0x0104,
        }
    }
}

impl FromStr for Id {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, ()> {
        let number = |s: &str| {
            let good = s.len() == 4 && s.bytes().all(|b| b.is_ascii_hexdigit());
            good.then(|| u16::from_str_radix(s, 16).ok()).flatten()
        };
        let (v, p) = s.split_once(':').ok_or(())?;
        match (number(v), number(p)) {
            // 0 is no vendor.
            (Some(vendor @ 1..), Some(product)) => Ok(Id { vendor, product }),
            _ => Err(()),
        }
    }
}

/// Where the kernel has its files.
pub(crate) const GADGETS: &str = "/sys/kernel/config/usb_gadget";
pub(crate) const CONTROLLERS: &str = "/sys/class/udc";
/// The stock system writes this after it has bound the device; s8, 4.
const ROLE: &str = "/proc/cviusb/otg_role";
pub(crate) const NAME: &str = "gluur";

const KEYBOARD: &str = "hid.keyboard";
const RELATIVE: &str = "hid.relative";
const ABSOLUTE: &str = "hid.absolute";
const DISK: &str = "mass_storage.drive";

/// The USB device as it should be.
#[derive(Debug, Clone)]
pub struct Device {
    pub id: Id,
    pub serial: String,
    /// The user who may change the image.
    pub drive_user: u32,
    /// The speed that somebody chose, see [`SpeedFiles::choose`].
    pub speed: Option<Speed>,
}

/// The drives for CDs and for disks, see [`crate::Disk`].
const DRIVES: [(&str, &str, &[u8; 28]); 2] = [
    // Vendor, product and revision have 8, 16 and 4 characters: SPC, "standard INQUIRY data".
    ("lun.0", "1", b"Gluur   Virtual CD      1.0 "),
    ("lun.1", "0", b"Gluur   Virtual disk    1.0 "),
];

/// The folders with the settings of the two drives.
pub fn drive_folders() -> [PathBuf; 2] {
    let function = Path::new(GADGETS).join(NAME).join("functions").join(DISK);
    DRIVES.map(|(name, ..)| function.join(name))
}

struct Setting {
    path: String,
    value: Vec<u8>,
    /// Only some kernels have it.
    optional: bool,
}

fn setting(path: impl Into<String>, value: impl AsRef<[u8]>) -> Setting {
    Setting {
        path: path.into(),
        value: value.as_ref().to_vec(),
        optional: false,
    }
}

impl Device {
    /// In the order in which they must be written.
    fn settings(&self, speed: Speed) -> Vec<Setting> {
        let hex = |n: u16| format!("0x{n:04x}");
        let mut all = vec![
            setting("idVendor", hex(self.id.vendor)),
            setting("idProduct", hex(self.id.product)),
            setting("bcdUSB", "0x0200"),
            setting("bcdDevice", "0x0100"),
            setting("strings/0x409/serialnumber", &self.serial),
            setting("strings/0x409/manufacturer", "Gluur"),
            setting("strings/0x409/product", "Gluur KVM"),
            // USB 2.0, 9.6.3: power from the bus, and it may wake the computer.
            setting("configs/c.1/bmAttributes", "0xa0"),
            setting("configs/c.1/MaxPower", "100"),
            setting("configs/c.1/strings/0x409/configuration", "Gluur KVM"),
            Setting {
                optional: true,
                ..setting(speed::LIMIT, speed::limit(speed))
            },
        ];
        // Keyboard and relative mouse also for a BIOS that reads no descriptors: HID 1.11, 4.2 and 4.3.
        for (name, protocol, boot, length, descriptor, wakes) in [
            (KEYBOARD, "1", "1", "8", reports::KEYBOARD, "1"),
            (RELATIVE, "2", "1", "4", reports::RELATIVE, "0"),
            (ABSOLUTE, "0", "0", "6", reports::ABSOLUTE, "0"),
        ] {
            let at = |s: &str| format!("functions/{name}/{s}");
            all.push(setting(at("protocol"), protocol));
            all.push(setting(at("subclass"), boot));
            all.push(setting(at("report_length"), length));
            all.push(setting(at("report_desc"), descriptor));
            all.push(Setting {
                optional: true,
                ..setting(at("wakeup_on_write"), wakes)
            });
        }
        for (drive, cdrom, name) in DRIVES {
            let at = |s: &str| format!("functions/{DISK}/{drive}/{s}");
            all.push(setting(at("removable"), "1"));
            // Before any image, so that the kernel never opens one for writing.
            all.push(setting(at("ro"), "1"));
            all.push(setting(at("cdrom"), cdrom));
            all.push(Setting {
                optional: true,
                ..setting(at("inquiry_string"), name)
            });
        }
        all
    }
}

pub(crate) fn write(path: &Path, value: &[u8]) -> io::Result<()> {
    let explain = |e: io::Error| io::Error::new(e.kind(), format!("{}: {e}", path.display()));
    let mut f = OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(path)
        .map_err(explain)?;
    f.write_all(value).map_err(explain)
}

pub(crate) fn trimmed(mut v: Vec<u8>) -> Vec<u8> {
    while v.last().is_some_and(|b| *b == b'\n' || *b == 0) {
        v.pop();
    }
    v
}

fn names(folder: &Path) -> io::Result<Vec<String>> {
    let mut names = Vec::new();
    for e in fs::read_dir(folder)? {
        names.extend(e?.file_name().into_string());
    }
    names.sort();
    Ok(names)
}

/// The USB controller. Boards with this chip have one.
pub(crate) fn controller(folder: &Path) -> io::Result<String> {
    let mut all = names(folder).unwrap_or_default();
    match (all.pop(), all.is_empty()) {
        (Some(c), true) => Ok(c),
        (None, _) => Err(io::Error::other(
            "this device has no USB controller for that",
        )),
        _ => Err(io::Error::other("there is more than one USB controller")),
    }
}

/// The kernel makes no more HID functions than this, connected or not; s8, 4.
const HID_MAX: usize = 4;

/// How many of them are not ours.
fn other_hid(gadgets: &Path) -> io::Result<usize> {
    let mut count = 0;
    for other in names(gadgets)?.iter().filter(|n| *n != NAME) {
        let functions = names(&gadgets.join(other).join("functions")).unwrap_or_default();
        count += functions.iter().filter(|f| f.starts_with("hid.")).count();
    }
    Ok(count)
}

fn is_defined(root: &Path, device: &Device, speed: Speed, controller: &str) -> bool {
    let same = |s: &Setting| {
        let path = root.join(&s.path);
        match fs::read(&path) {
            // A binary value can end with anything.
            Ok(v) => v == s.value || trimmed(v) == trimmed(s.value.clone()),
            Err(_) => s.optional && !path.exists(),
        }
    };
    let bound = fs::read(root.join("UDC")).map(trimmed);
    bound.is_ok_and(|b| b == controller.as_bytes())
        && device.settings(speed).iter().all(same)
        && SpeedFiles::default().is_switched(speed)
        && [KEYBOARD, RELATIVE, ABSOLUTE, DISK]
            .iter()
            .all(|f| root.join("configs/c.1").join(f).exists())
}

/// Takes our own device away, in the opposite order.
fn remove(root: &Path) -> io::Result<()> {
    let _ = write(&root.join("UDC"), b"\n");
    let folders = |f: &str| {
        let f = root.join(f);
        names(&f)
            .unwrap_or_default()
            .into_iter()
            .map(move |n| f.join(n))
    };
    for config in folders("configs") {
        for e in fs::read_dir(&config)? {
            let e = e?;
            if e.file_type()?.is_symlink() {
                fs::remove_file(e.path())?;
            }
        }
        for language in names(&config.join("strings")).unwrap_or_default() {
            fs::remove_dir(config.join("strings").join(language))?;
        }
        fs::remove_dir(config)?;
    }
    for (drive, ..) in &DRIVES[1..] {
        // The first one belongs to the function.
        let _ = fs::remove_dir(root.join("functions").join(DISK).join(drive));
    }
    for f in folders("functions").chain(folders("strings")) {
        fs::remove_dir(f)?;
    }
    fs::remove_dir(root)
}

fn create(root: &Path, device: &Device, speed: Speed, controller: &str) -> io::Result<()> {
    let folder = |p: &str| DirBuilder::new().recursive(true).create(root.join(p));
    for f in [
        "",
        "strings/0x409",
        "configs/c.1",
        "configs/c.1/strings/0x409",
    ] {
        folder(f)?;
    }
    let functions = [KEYBOARD, RELATIVE, ABSOLUTE, DISK];
    for f in functions {
        folder(&format!("functions/{f}"))?;
    }
    for (drive, ..) in DRIVES {
        folder(&format!("functions/{DISK}/{drive}"))?;
    }
    for s in device.settings(speed) {
        let path = root.join(&s.path);
        if !s.optional || path.exists() {
            write(&path, &s.value)?;
        }
    }
    for f in functions {
        let link = root.join("configs/c.1").join(f);
        std::os::unix::fs::symlink(root.join("functions").join(f), link)?;
    }
    // The device works without this too.
    if let Err(e) = SpeedFiles::default().set_switch(speed) {
        gluur_core::log!("start: the speed of the USB device cannot be set: {e}");
    }
    write(&root.join("UDC"), controller.as_bytes())
}

/// What follows after each connection.
pub(crate) fn connected() -> io::Result<()> {
    let role = Path::new(ROLE);
    if role.exists() {
        write(role, b"device")?;
    }
    Ok(())
}

/// Whether the kernel can be a USB device here, and has the interface for that.
pub fn has_port() -> bool {
    Path::new(GADGETS).exists() && controller(Path::new(CONTROLLERS)).is_ok()
}

/// Defines the USB device and connects it to the port. One that is there already as it should be stays, so that a computer that installs
/// from the drive does not notice that the server started again.
pub fn define(device: &Device) -> io::Result<()> {
    let gadgets = Path::new(GADGETS);
    if !gadgets.exists() {
        return Err(io::Error::other(format!("there is no {GADGETS}")));
    }
    let controller = controller(Path::new(CONTROLLERS))?;
    for other in names(gadgets)?.iter().filter(|n| *n != NAME) {
        if fs::read(gadgets.join(other).join("UDC")).is_ok_and(|b| !trimmed(b).is_empty()) {
            return Err(io::Error::other(format!(
                "another program uses the USB port for the device \"{other}\""
            )));
        }
    }
    let root = gadgets.join(NAME);
    let speed = SpeedFiles::default().choose(device.speed);
    if is_defined(&root, device, speed, &controller) {
        gluur_core::log!("start: the USB device is there already");
    } else {
        if root.exists() {
            remove(&root)?;
        }
        // Otherwise the kernel says only "no such device".
        let used = other_hid(gadgets)?;
        if used + 3 > HID_MAX {
            return Err(io::Error::other(format!(
                "other USB devices keep {used} of the {HID_MAX} keyboards and mice that the kernel allows, also when they are not connected, and we need 3"
            )));
        }
        if let Err(e) = create(&root, device, speed, &controller) {
            let _ = remove(&root);
            return Err(e);
        }
        gluur_core::log!(
            "start: made the USB device {:04x}:{:04x}",
            device.id.vendor,
            device.id.product
        );
    }
    connected()?;
    // Not the other settings: the drive role cannot make a drive writable.
    for f in drive_folders() {
        std::os::unix::fs::lchown(f.join("file"), Some(device.drive_user), None)?;
        let force = f.join(crate::disk::FORCE);
        if force.exists() {
            std::os::unix::fs::lchown(force, Some(device.drive_user), None)?;
        }
    }
    Ok(())
}

pub struct HidFile(File);

impl Node for HidFile {
    fn write(&mut self, report: &[u8]) -> io::Result<()> {
        self.0.write(report).map(|_| ())
    }

    fn lights(&mut self) -> Option<u8> {
        let (mut report, mut last) = ([0; 64], None);
        // At most as many as the kernel keeps, so that this ends.
        for _ in 0..8 {
            match self.0.read(&mut report) {
                Ok(1..) => last = Some(report[0]),
                _ => break,
            }
        }
        last
    }
}

/// `state` says `configured` also when the computer sleeps, so there are two files.
pub struct BusFiles {
    state: File,
    suspended: Option<File>,
}

impl Bus for BusFiles {
    fn state(&mut self) -> Usb {
        let mut b = [0; 32];
        let n = self.state.read_at(&mut b, 0).unwrap_or(0);
        if b[..n].trim_ascii() != b"configured" {
            return Usb::Unplugged;
        }
        let mut b = [0; 1];
        let sleeps = self.suspended.as_ref().map(|f| f.read_at(&mut b, 0));
        if matches!(sleeps, Some(Ok(1))) && b == *b"1" {
            Usb::Asleep
        } else {
            Usb::Ready
        }
    }
}

fn node(function: &str) -> io::Result<HidFile> {
    let number = Path::new(GADGETS)
        .join(NAME)
        .join("functions")
        .join(function)
        .join("dev");
    let number = fs::read_to_string(&number)
        .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", number.display())))?;
    let wanted = number.trim().split_once(':');
    let wanted = wanted.and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?)));
    for i in 0..4 {
        let path = format!("/dev/hidg{i}");
        let Ok(m) = fs::metadata(&path) else { continue };
        let is = (rustix::fs::major(m.rdev()), rustix::fs::minor(m.rdev()));
        if m.file_type().is_char_device() && Some(is) == wanted {
            let flags = OFlags::NONBLOCK.bits() as i32;
            let f = OpenOptions::new()
                .read(true)
                .write(true)
                .custom_flags(flags)
                .open(path)?;
            return Ok(HidFile(f));
        }
    }
    Err(io::Error::other(format!("no device file for {function}")))
}

/// Opens the keyboard and the mice of the device that [`define`] made.
pub fn open_hid(tuning: Tuning) -> io::Result<Hid<HidFile, BusFiles>> {
    let nodes = [node(KEYBOARD)?, node(RELATIVE)?, node(ABSOLUTE)?];
    let c = Path::new(CONTROLLERS).join(controller(Path::new(CONTROLLERS))?);
    // The second name is the one of newer kernels.
    let suspended = ["gadget", "gadget.0"]
        .iter()
        .find_map(|g| File::open(c.join("device").join(g).join("suspended")).ok());
    if suspended.is_none() {
        gluur_core::log!("input: cannot see whether the computer sleeps");
    }
    let bus = BusFiles {
        state: File::open(c.join("state"))?,
        suspended,
    };
    Ok(Hid::new(nodes, bus, tuning))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_checked() {
        let id = Id {
            vendor: 0x12ab,
            product: 1,
        };
        assert_eq!("12ab:0001".parse(), Ok(id));
        for bad in [
            "",
            "12ab",
            "12ab:",
            "0000:0001",
            "+2ab:0001",
            "12ab:00011",
            "12ab:0001:",
        ] {
            assert_eq!(bad.parse::<Id>(), Err(()), "{bad}");
        }
    }
}
