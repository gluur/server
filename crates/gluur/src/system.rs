//! The files for the system around the server, `ssh`, `root-password`, `time`, `time-dhcp`, `clock`, `hostname`, `card`, both for the USB drive, and
//! `factory-reset`, and the program that applies them.
//!
//! Only the starting process, or the import before the server, writes them. The web role can ask for thirteen changes and nothing else.
//! What the files say counts, so everything here reads them again each time.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use gluur_core::card;
use gluur_core::clock;
use gluur_core::handoff::ToRole;
use gluur_core::hostname::{Hostname, Naming};
use gluur_core::ssh::{self, Key};
use gluur_core::system::{Change, Mark, RootHash, State};
use gluur_core::usb_drive;
use rustix::fs::OFlags;
use rustix::process::{Pid, Signal, geteuid, kill_process_group};

use crate::{Around, sandbox, screen};

/// Names in the folder.
pub const SSH: &str = "ssh";
pub const ROOT: &str = "root-password";
pub const KEYS: &str = "authorized_keys";
pub const TIME: &str = "time";
/// What an administrator wants with the memory card. The system removes it before it begins.
const CARD: &str = "card";
pub const HOSTNAME: &str = "hostname";
/// Whether the time servers of the router count too. Beside [`TIME`], whose form an older system must still take after going back.
const TIME_DHCP: &str = "time-dhcp";
/// The time of a browser. The system removes it.
const CLOCK: &str = "clock";
/// When an unused USB drive closes, and the wish to open one now, which the system removes before it begins.
const DRIVE_MINUTES: &str = "usb-drive-minutes";
const DRIVE_NOW: &str = "usb-drive-now";
/// All settings are erased at the next start. It goes with them. See notes/reset.md.
const RESET: &str = "factory-reset";
/// `root` has no password. Nothing that somebody types has this as its hash.
pub const LOCKED: &str = "!\n";

/// So long the program may take.
const LONGEST: Duration = Duration::from_secs(30);
/// How often we look what the system says about the clock and the name.
const LOOK: Duration = Duration::from_secs(1);

/// The keys in this file. As for the system, one wrong line makes the whole file count as nothing.
fn keys(path: &Path) -> Result<Vec<Key>, ssh::Wrong> {
    ssh::read_stored(&read(path, ssh::FILE_MAX as u64).unwrap_or_default())
}

/// Reads a small file of the system. `None`: it is not there, or it is something else.
fn small(path: &Path) -> Option<String> {
    read(path, 1024)
}

/// What is longer is cut.
fn read(path: &Path, most: u64) -> Option<String> {
    let mut options = OpenOptions::new();
    let flags = OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let file = options.read(true).custom_flags(flags.bits() as i32);
    let file = file.open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut text = String::new();
    file.take(most).read_to_string(&mut text).ok()?;
    Some(text)
}

/// Which password `root` has. Whatever is no hash of ours counts as locked, as for the system.
pub fn root(folder: &Path) -> Option<Mark> {
    let text = small(&folder.join(ROOT))?;
    RootHash::read(text.strip_suffix('\n')?).map(|h| h.mark())
}

/// Who sets the clock. Without the file, or when it is damaged, it is as if nobody chose anything.
pub fn time(folder: &Path) -> clock::Settings {
    let text = read(&folder.join(TIME), clock::FILE_MAX as u64);
    let mut settings = text
        .and_then(|t| clock::Settings::read(&t))
        .unwrap_or_default();
    settings.dhcp = match small(&folder.join(TIME_DHCP)).as_deref() {
        Some(t) => t != "off\n",
        // An older version had no such file. Whoever chose servers then did not want others.
        None => !settings.has_own(),
    };
    settings
}

/// The name that somebody chose. A damaged file counts as none, as for the system.
pub fn hostname(folder: &Path) -> Option<Hostname> {
    Hostname::read(&small(&folder.join(HOSTNAME))?)
}

/// `built_in`: a file with keys that the image has.
fn state(folder: &Path, built_in: Option<&Path>, done: u8, works: bool) -> State {
    let own = keys(&folder.join(KEYS));
    let mut state = State {
        done,
        ssh: false,
        damaged: own.is_err(),
        keys: own.unwrap_or_default(),
        built_in: built_in.is_some_and(|p| keys(p).is_ok_and(|k| !k.is_empty())),
        root: root(folder),
        works,
        clock: time(folder),
        time: None,
        card: None,
        naming: Naming {
            chosen: hostname(folder),
            ..Naming::default()
        },
        drive: None,
        can_reset: false,
        resets: fs::symlink_metadata(folder.join(RESET)).is_ok(),
        unfinished: false,
    };
    state.ssh = match small(&folder.join(SSH)).as_deref() {
        Some("on\n") => true,
        None => state.has_key(),
        Some(_) => false,
    };
    state
}

/// Replaces a file as a whole. Without a change nothing is written.
/// The system refuses a file with another owner or mode, so that counts as a change.
pub fn replace(path: &Path, text: &str, mode: u32) -> io::Result<()> {
    let ours = fs::symlink_metadata(path)
        .is_ok_and(|m| m.mode() & 0o7777 == mode && m.uid() == geteuid().as_raw());
    if ours && read(path, text.len() as u64 + 1).as_deref() == Some(text) {
        return Ok(());
    }
    let folder = path.parent().unwrap_or(Path::new("/"));
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(folder)?;
    let new = path.with_extension("new");
    match fs::remove_file(&new) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut options = OpenOptions::new();
    let mut file = options.write(true).create_new(true).mode(mode).open(&new)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    fs::rename(&new, path)?;
    File::open(folder)?.sync_all()
}

/// What the starting process has to do with it.
pub struct System {
    folder: PathBuf,
    program: PathBuf,
    keys: Option<PathBuf>,
    /// What the system says about the clock, where, and when we looked.
    time: Option<clock::Status>,
    time_file: PathBuf,
    /// The same for the memory card, on a device that has one beside its storage.
    card: Option<card::Status>,
    card_file: Option<PathBuf>,
    /// The same for the USB drive.
    drive: Option<u8>,
    drive_file: PathBuf,
    /// The same for the name: which one it uses by itself, and which one it announces.
    names: (Option<Hostname>, String),
    hostname_file: PathBuf,
    /// Whether the system can erase all settings, and where it says so.
    /// Whether it can erase all settings, and whether something is left of the last time.
    can_reset: (bool, bool),
    reset_file: PathBuf,
    announced: Option<PathBuf>,
    looked: Instant,
    /// The view of the file system from before we made our own, for the program and what it starts.
    mounts: Option<File>,
    running: Option<(Child, Instant)>,
    /// Something changed after the program was started.
    again: bool,
    /// Those that did not even end when they were killed.
    lost: Vec<Child>,
    works: bool,
    /// The web role waits for an answer.
    asked: bool,
    done: u8,
}

impl System {
    /// Before the starting process has its own view of the file system.
    pub fn new(around: Around) -> io::Result<Self> {
        let mounts = sandbox::is_root().then(|| File::open("/proc/self/ns/mnt"));
        let mut system = System {
            folder: around.folder,
            program: around.program,
            keys: around.keys,
            time: None,
            time_file: around.time,
            card: None,
            card_file: around.card,
            drive: None,
            drive_file: around.drive,
            names: Default::default(),
            hostname_file: around.hostname,
            can_reset: (false, false),
            reset_file: around.reset,
            announced: around.announced,
            looked: Instant::now(),
            mounts: mounts.transpose()?,
            running: None,
            again: false,
            lost: Vec::new(),
            works: true,
            asked: false,
            done: 0,
        };
        // The program calls a damaged file a mistake. It means the same as this.
        let there = fs::symlink_metadata(system.folder.join(ROOT)).is_ok();
        if there && root(&system.folder).is_none() {
            let written = replace(&system.folder.join(ROOT), LOCKED, 0o600);
            if let Err(e) = written {
                gluur_core::log!("start: {ROOT} is damaged and cannot be replaced: {e}");
            }
        }
        system.look();
        // An earlier server may have ended between the file and the program.
        system.apply();
        Ok(system)
    }

    fn state(&self) -> State {
        let mut state = state(&self.folder, self.keys.as_deref(), self.done, self.works);
        state.time = self.time.clone();
        state.card = self.card.clone();
        state.drive = self.drive;
        (state.naming.default, state.naming.used) = self.names.clone();
        (state.can_reset, state.unfinished) = self.can_reset;
        state
    }

    /// Returns whether the system says something else about the clock, the card, the USB drive or the name.
    fn look(&mut self) -> bool {
        self.looked = Instant::now();
        let text = read(&self.time_file, clock::FILE_MAX as u64);
        let now = text.and_then(|t| clock::Status::read(&t));
        let card = self.card_file.as_ref();
        let card = card.and_then(|f| card::Status::read(&read(f, card::FILE_MAX as u64)?));
        let drive = read(&self.drive_file, usb_drive::FILE_MAX as u64);
        let drive = drive.and_then(|t| usb_drive::read(&t));
        let default = small(&self.hostname_file).and_then(|t| Naming::default_in(&t));
        // The role of the screen says in the log when that file cannot be used.
        let used = self.announced.as_deref().map(screen::announced);
        let names = (default, used.and_then(Result::ok).unwrap_or_default());
        let can_reset = match small(&self.reset_file).as_deref() {
            Some("possible\n") => (true, false),
            Some("possible\nunfinished\n") => (true, true),
            _ => (false, false),
        };
        let new = now != self.time
            || card != self.card
            || drive != self.drive
            || names != self.names
            || can_reset != self.can_reset;
        (self.time, self.card, self.drive, self.names) = (now, card, drive, names);
        self.can_reset = can_reset;
        new
    }

    /// For a new web role.
    pub fn first(&mut self) -> ToRole {
        self.done = 0;
        ToRole::System(Box::new(self.state()))
    }

    pub fn change(&mut self, change: &Change) {
        let file = |name, text: &str, mode| replace(&self.folder.join(name), text, mode);
        let keys = |new: &dyn Fn(&str) -> io::Result<String>| {
            let path = self.folder.join(KEYS);
            let text = new(&read(&path, ssh::FILE_MAX as u64).unwrap_or_default())?;
            // Without this file, whether SSH is on depends on the keys. A change of the keys must not turn it on or off.
            if small(&self.folder.join(SSH)).is_none() {
                let on = self.state().ssh;
                file(SSH, if on { "on\n" } else { "off\n" }, 0o644)?;
            }
            if !text.is_empty() {
                return file(KEYS, &text, 0o600);
            }
            match fs::remove_file(&path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
                _ => File::open(&self.folder)?.sync_all(),
            }
        };
        let gone = |name| match fs::remove_file(self.folder.join(name)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
            Ok(()) => File::open(&self.folder)?.sync_all(),
        };
        let (what, written) = match change {
            Change::SshOn => ("SSH is on", file(SSH, "on\n", 0o644)),
            Change::SshOff => ("SSH is off", file(SSH, "off\n", 0o644)),
            Change::Root(hash) => {
                let text = format!("{}\n", hash.text());
                ("root has a new password", file(ROOT, &text, 0o600))
            }
            Change::Locked => ("root has no password", file(ROOT, LOCKED, 0o600)),
            Change::Add(new) => (
                "there are new keys for SSH",
                keys(&|old| ssh::add(old, new).ok_or_else(|| io::ErrorKind::FileTooLarge.into())),
            ),
            Change::Remove(key) => (
                "a key for SSH is removed",
                keys(&|old| Ok(ssh::remove(old, key))),
            ),
            Change::Clock(settings) => (
                "the settings for the clock are new",
                file(
                    TIME_DHCP,
                    if settings.dhcp { "on\n" } else { "off\n" },
                    0o600,
                )
                .and_then(|()| file(TIME, &settings.text(), 0o600)),
            ),
            Change::Now(seconds) => (
                "the clock gets the time of a browser",
                file(CLOCK, &format!("{seconds}\n"), 0o600),
            ),
            Change::DriveMinutes(minutes) => (
                "an unused USB drive closes after another time",
                file(DRIVE_MINUTES, &format!("{minutes}\n"), 0o600),
            ),
            Change::DriveOpen => (
                "the device restarts with the card as a USB drive",
                match self.drive {
                    Some(_) => file(DRIVE_NOW, "open\n", 0o600),
                    None => Err(io::Error::other("this device cannot do that")),
                },
            ),
            Change::Card(wish) => {
                let card = self.card.as_ref();
                let can = card.is_some_and(|c| match wish {
                    card::Wish::Erase(id) => c.can_erase(id),
                    card::Wish::Restart => c.needs_restart(),
                });
                let what = match wish {
                    card::Wish::Erase(_) => "the memory card will be erased",
                    card::Wish::Restart => "the device restarts for the memory card",
                };
                if can {
                    (what, file(CARD, &wish.text(), 0o600))
                } else {
                    (what, Err(io::Error::other("it is another card now")))
                }
            }
            Change::Name(name) => (
                "the name of the device is new",
                match name {
                    Some(name) => file(HOSTNAME, &name.text(), 0o644),
                    None => gone(HOSTNAME),
                },
            ),
            Change::Reset { images } => (
                "all settings will be erased, and the device restarts",
                match (self.can_reset.0, images) {
                    (false, _) => Err(io::Error::other("the system cannot do that")),
                    (true, false) => file(RESET, "erase\n", 0o600),
                    (true, true) => file(RESET, "erase images\n", 0o600),
                },
            ),
        };
        let stored = written.is_ok();
        match written {
            Ok(()) => gluur_core::log!("start: {what}"),
            // The web role sees that nothing changed.
            Err(e) => gluur_core::log!("start: this cannot be stored: {what}: {e}"),
        }
        self.done = self.done.wrapping_add(1);
        self.asked = true;
        let once = matches!(
            change,
            Change::Card(_) | Change::DriveOpen | Change::Reset { .. }
        );
        if stored || !once {
            self.apply();
        }
    }

    /// Something else is going on now. The web role sees that nothing changed.
    pub fn refuse(&mut self, why: &str) {
        gluur_core::log!("start: refused a change of the system: {why}");
        self.done = self.done.wrapping_add(1);
        self.asked = true;
    }

    fn apply(&mut self) {
        if self.running.is_some() {
            self.again = true;
            return;
        }
        self.again = false;
        let mut command = Command::new(&self.program);
        command
            .env_clear()
            .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
            .current_dir("/")
            .stdin(Stdio::null());
        sandbox::on_its_own(&mut command, self.mounts.as_ref());
        match command.spawn() {
            Ok(child) => self.running = Some((child, Instant::now())),
            Err(e) => self.failed(&format!("it does not start: {e}")),
        }
    }

    fn failed(&mut self, why: &str) {
        self.works = false;
        let program = self.program.display();
        gluur_core::log!("start: {program} did not change the system: {why}");
    }

    /// What to tell the web role now.
    pub fn work(&mut self) -> Option<ToRole> {
        self.lost.retain_mut(|c| matches!(c.try_wait(), Ok(None)));
        if let Some((child, since)) = &mut self.running {
            match child.try_wait() {
                Ok(None) if since.elapsed() < LONGEST => return None,
                Ok(None) => {
                    if let Some((mut child, _)) = self.running.take() {
                        // With everything that it started.
                        let _ = kill_process_group(Pid::from_child(&child), Signal::KILL);
                        let _ = child.kill();
                        self.lost.push(child);
                    }
                    self.failed("it takes too long");
                }
                Ok(Some(status)) => {
                    self.running = None;
                    if status.success() {
                        self.works = true;
                    } else {
                        self.failed(&status.to_string());
                    }
                }
                Err(e) => {
                    self.running = None;
                    self.failed(&e.to_string());
                }
            }
            if self.again {
                self.apply();
                if self.running.is_some() {
                    return None;
                }
            }
        }
        // Only here: while the program runs, this would look like the answer to a change.
        // With an answer it looks at once: the program may just have written something new.
        let new = (self.asked || self.looked.elapsed() >= LOOK) && self.look();
        (std::mem::take(&mut self.asked) || new).then(|| ToRole::System(Box::new(self.state())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    struct Folder(PathBuf);
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn folder(name: &str) -> Folder {
        let d = std::env::temp_dir().join(format!("gluur-system-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        Folder(d)
    }

    fn hash() -> RootHash {
        let text = format!("$6$rounds=100000${}${}", "s".repeat(16), "h".repeat(86));
        RootHash::read(&text).unwrap()
    }

    #[test]
    fn a_missing_or_damaged_file_is_the_safe_choice() {
        let f = folder("damaged");
        let empty = state(&f.0, None, 0, true);
        assert_eq!(
            (empty.ssh, empty.has_key(), empty.damaged, empty.root),
            (false, false, false, None)
        );
        fs::create_dir(&f.0).unwrap();
        let good = format!("{}\n", hash().text());
        fs::write(f.0.join(ROOT), &good).unwrap();
        assert_eq!(state(&f.0, None, 0, true).root, Some(hash().mark()));
        let long = format!("{good}{}", "x".repeat(5000));
        let (two, open) = (format!("{good}{good}"), &good[..good.len() - 1]);
        for bad in ["", "!", "!\n", "\n", "*\n", open, &two, &long, "\u{0}"] {
            fs::write(f.0.join(ROOT), bad).unwrap();
            assert_eq!(state(&f.0, None, 0, true).root, None, "{bad:?}");
        }
        fs::write(f.0.join(ROOT), [0xff; 9]).unwrap();
        assert_eq!(state(&f.0, None, 0, true).root, None);
        fs::remove_file(f.0.join(ROOT)).unwrap();
        fs::write(f.0.join("elsewhere"), &good).unwrap();
        std::os::unix::fs::symlink(f.0.join("elsewhere"), f.0.join(ROOT)).unwrap();
        assert_eq!(state(&f.0, None, 0, true).root, None);

        // An image with a key and without the file has SSH on.
        let key =
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4f me";
        fs::write(f.0.join(KEYS), format!("# mine\r\n\r\n{key}\r\n")).unwrap();
        assert!(state(&f.0, None, 0, true).ssh && state(&f.0, None, 0, true).has_key());
        fs::remove_file(f.0.join(KEYS)).unwrap();
        // So has one with a key in the system itself.
        let built_in = f.0.join("built-in");
        assert!(!state(&f.0, Some(&built_in), 0, true).ssh);
        let wrong = format!("{key}\nnot a key\n");
        for bad in ["", "# only this\n", "key\n", &wrong] {
            fs::write(&built_in, bad).unwrap();
            fs::write(f.0.join(KEYS), bad).unwrap();
            assert!(!state(&f.0, Some(&built_in), 0, true).has_key(), "{bad:?}");
        }
        fs::remove_file(f.0.join(KEYS)).unwrap();
        fs::write(&built_in, key).unwrap();
        let s = state(&f.0, Some(&built_in), 0, true);
        assert!(s.ssh && s.built_in && !state(&f.0, None, 0, true).ssh);
        for bad in ["", "on", "ON\n", "off\n", "on\non\n"] {
            fs::write(f.0.join(SSH), bad).unwrap();
            assert!(!state(&f.0, None, 0, true).ssh, "{bad:?}");
        }
        fs::write(f.0.join(SSH), "on\n").unwrap();
        assert!(state(&f.0, None, 0, true).ssh);
    }

    #[test]
    fn a_file_is_replaced_as_a_whole_with_its_mode() {
        let f = folder("replace");
        let path = f.0.join("deep").join(ROOT);
        for text in ["one\n", "two\n"] {
            replace(&path, text, 0o600).unwrap();
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        // The same text with another mode is written again, and without a change nothing is.
        let which = || fs::metadata(&path).unwrap().ino();
        let before = which();
        replace(&path, "two\n", 0o600).unwrap();
        assert_eq!(which(), before);
        for mode in [0o644, 0o400, 0o4600] {
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
            replace(&path, "two\n", 0o600).unwrap();
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o7777,
                0o600,
                "{mode:o}"
            );
            assert_eq!(fs::read_to_string(&path).unwrap(), "two\n");
        }
        // What an earlier try left there does not matter.
        fs::write(path.with_extension("new"), "half").unwrap();
        replace(&path, "three\n", 0o600).unwrap();
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
        // It cannot be stored, and then the old one is still complete.
        fs::create_dir(path.with_extension("new")).unwrap();
        assert!(replace(&path, "four\n", 0o600).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "three\n");
    }
}
