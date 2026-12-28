//! Short texts between a running version and the process that started it, one packet for each.
//!
//! The two can be different versions of Gluur, and the starting one is never updated. So this may only be extended: unknown texts and names are
//! ignored.

use std::io;
use std::os::fd::AsFd;

use rustix::net::{RecvFlags, SendFlags};

use gluur_core::board::Slot;

use crate::Version;
use crate::systems::{Failed, Why};

/// The longest one is the address of a file, see `gluur_look::Place`.
const MAX: usize = 8192;

/// What a version hears when it starts, and what it shows to the owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Info {
    pub version: Version,
    /// The one to which the owner can go back.
    pub before: Option<Version>,
    /// One that did not work, so that this one runs again.
    pub failed: Option<Version>,
    /// This version goes away again unless it starts cleanly.
    pub trial: bool,
    /// There is a folder for updates.
    pub possible: bool,
    /// There should be one, but it cannot be used. So the version of the system image runs.
    pub damaged: bool,
    /// Which of two systems runs, on a device that has them.
    pub slot: Option<Slot>,
    /// The version of that system. Without it no system can be installed.
    pub system: Option<Version>,
    /// The system to which the owner can go back.
    pub system_before: Option<Version>,
    pub system_failed: Option<Failed>,
    /// The trial is about the system, not about the server.
    pub system_trial: bool,
    /// Nobody chose this system: the one that should run does not start.
    pub system_unchosen: bool,
}

impl Default for Info {
    fn default() -> Self {
        Info {
            version: crate::this(),
            before: None,
            failed: None,
            trial: false,
            possible: false,
            damaged: false,
            slot: None,
            system: None,
            system_before: None,
            system_failed: None,
            system_trial: false,
            system_unchosen: false,
        }
    }
}

impl Info {
    pub fn text(&self) -> String {
        let v = |v: Option<Version>| v.map_or(String::new(), |v| v.to_string());
        let failed = self.system_failed;
        format!(
            "version={},before={},failed={},trial={},possible={},damaged={},slot={},system={},system-before={},system-failed={},why={},system-trial={},system-unchosen={}",
            self.version,
            v(self.before),
            v(self.failed),
            u8::from(self.trial),
            u8::from(self.possible),
            u8::from(self.damaged),
            self.slot.map_or("", Slot::name),
            v(self.system),
            v(self.system_before),
            v(failed.map(|f| f.version)),
            failed.map_or("", |f| f.why.name()),
            u8::from(self.system_trial),
            u8::from(self.system_unchosen),
        )
    }

    /// `None` without a version.
    pub fn read(text: &str) -> Option<Self> {
        let get = |name: &str| {
            let mut all = text.split(',').filter_map(|p| p.split_once('='));
            all.find(|(n, _)| *n == name).map(|(_, v)| v)
        };
        let version = |name| get(name).and_then(|v| v.parse().ok());
        let why = get("why").and_then(|n| Why::ALL.into_iter().find(|w| w.name() == n));
        Some(Info {
            version: version("version")?,
            before: version("before"),
            failed: version("failed"),
            trial: get("trial") == Some("1"),
            possible: get("possible") == Some("1"),
            damaged: get("damaged") == Some("1"),
            slot: get("slot").and_then(Slot::from_name),
            system: version("system"),
            system_before: version("system-before"),
            system_failed: version("system-failed")
                .zip(why)
                .map(|(version, why)| Failed { version, why }),
            system_trial: get("system-trial") == Some("1"),
            system_unchosen: get("system-unchosen") == Some("1"),
        })
    }
}

/// From a running version to the process that started it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wish {
    /// This version has started cleanly, or somebody uses the system that nobody chose.
    Keep,
    /// Try this one, which was just installed.
    Try(Version),
    /// Go back to the one before.
    Back,
    /// Restart the device with the system that was just installed.
    TrySystem(Version),
    /// Restart the device with the system before.
    BackSystem,
}

impl Wish {
    pub fn text(self) -> String {
        match self {
            Wish::Keep => "keep".into(),
            Wish::Try(v) => format!("try {v}"),
            Wish::Back => "back".into(),
            Wish::TrySystem(v) => format!("try-system {v}"),
            Wish::BackSystem => "back-system".into(),
        }
    }

    pub fn read(text: &str) -> Option<Self> {
        match text {
            "keep" => Some(Wish::Keep),
            "back" => Some(Wish::Back),
            "back-system" => Some(Wish::BackSystem),
            t => {
                let (what, v) = t.split_once(' ')?;
                let v = v.parse().ok()?;
                match what {
                    "try" => Some(Wish::Try(v)),
                    "try-system" => Some(Wish::TrySystem(v)),
                    _ => None,
                }
            }
        }
    }
}

/// From the update role to the starting process of the same version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Report {
    /// The signature is right. Open the places for a kernel and a system of these sizes.
    Open([u64; 2]),
    /// This key no longer counts, by its fingerprint.
    Retire(String),
    /// This version of the server is installed.
    Server(Version),
    /// This system is written and checked.
    System(Version),
}

impl Report {
    pub fn text(&self) -> String {
        match self {
            Report::Open([k, s]) => format!("open {k} {s}"),
            Report::Retire(f) => format!("retire {f}"),
            Report::Server(v) => format!("server {v}"),
            Report::System(v) => format!("system {v}"),
        }
    }

    pub fn read(text: &str) -> Option<Self> {
        let words: Vec<&str> = text.split(' ').collect();
        match words[..] {
            ["open", k, s] => Some(Report::Open([k.parse().ok()?, s.parse().ok()?])),
            ["retire", f] if crate::package::is_fingerprint(f) => Some(Report::Retire(f.into())),
            ["server", v] => Some(Report::Server(v.parse().ok()?)),
            ["system", v] => Some(Report::System(v.parse().ok()?)),
            _ => None,
        }
    }
}

pub fn send(to: impl AsFd, text: &str) -> io::Result<()> {
    rustix::net::send(to, text.as_bytes(), SendFlags::NOSIGNAL)?;
    Ok(())
}

/// Waits for the next text. `None` when the other side is gone.
pub fn receive(from: impl AsFd) -> io::Result<Option<String>> {
    receive_with(from, RecvFlags::empty())
}

/// The same without waiting. `WouldBlock`: there is nothing yet.
pub fn receive_now(from: impl AsFd) -> io::Result<Option<String>> {
    receive_with(from, RecvFlags::DONTWAIT)
}

fn receive_with(from: impl AsFd, flags: RecvFlags) -> io::Result<Option<String>> {
    let mut data = vec![0; MAX];
    let (n, _) = rustix::net::recv(from, &mut data, flags)?;
    Ok((n > 0).then(|| String::from_utf8_lossy(&data[..n]).into_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_survive() {
        let v = |s: &str| s.parse().unwrap();
        let info = Info {
            version: v("1.2.3"),
            before: Some(v("1.2.2")),
            failed: None,
            trial: true,
            possible: true,
            damaged: true,
            slot: Some(Slot::B),
            system: Some(v("1.3.0")),
            system_before: Some(v("1.2.0")),
            system_failed: Some(Failed {
                version: v("1.4.0"),
                why: Why::Unused,
            }),
            system_trial: true,
            system_unchosen: true,
        };
        // The longest one arrives completely.
        let long = v(&format!("1.2.3-{}", "x".repeat(42)));
        let longest = Info {
            version: long,
            before: Some(long),
            failed: Some(long),
            system: Some(long),
            system_before: Some(long),
            system_failed: info.system_failed.map(|f| Failed { version: long, ..f }),
            ..info
        };
        assert!(longest.text().len() < MAX);
        for i in [info, longest, Info::default()] {
            assert_eq!(Info::read(&i.text()), Some(i));
        }
        // From a newer or an older one.
        let i = Info::read("new=1,version=1.2.3,trial=2").unwrap();
        assert_eq!((i.version, i.trial, i.before), (v("1.2.3"), false, None));
        assert_eq!(Info::read("before=1.2.3"), None);
        let new = v("1.2.3");
        for w in [
            Wish::Keep,
            Wish::Back,
            Wish::BackSystem,
            Wish::Try(new),
            Wish::TrySystem(new),
        ] {
            assert_eq!(Wish::read(&w.text()), Some(w));
        }
        for bad in ["", "try", "try ", "try ..", "keep it", "back 1.2.3"] {
            assert_eq!(Wish::read(bad), None);
        }
        let open = Report::Open([1, u64::MAX]);
        for r in [
            open,
            Report::Retire("0f".repeat(32)),
            Report::Server(new),
            Report::System(new),
        ] {
            assert_eq!(Report::read(&r.text()), Some(r));
        }
        // Two keys in one message would go past the rule that one is always left.
        let key = "0f".repeat(32);
        for bad in [
            format!("{key}\n{key}"),
            "00ff".into(),
            String::new(),
            key.to_uppercase(),
        ] {
            assert_eq!(Report::read(&format!("retire {bad}")), None);
        }
        for bad in ["", "open", "open 1", "open 1 -1", "open 1 2 3", "system x"] {
            assert_eq!(Report::read(bad), None);
        }
    }
}
