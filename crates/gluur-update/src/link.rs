//! Short texts between a running version and the process that started it, one packet for each.
//!
//! The two can be different versions of Gluur, and the starting one is never updated. So this may only be extended: unknown texts and names are
//! ignored.

use std::io;
use std::os::fd::AsFd;

use rustix::net::{RecvFlags, SendFlags};

use crate::Version;

const MAX: usize = 256;

/// What a version hears when it starts, and what it shows to the owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Info {
    pub version: Version,
    /// The one to which the owner can go back.
    pub before: Option<Version>,
    /// One that did not work, so that this one runs again.
    pub failed: Option<Version>,
    /// This version goes away again unless somebody uses it soon.
    pub trial: bool,
    /// There is a folder for updates.
    pub possible: bool,
    /// There should be one, but it cannot be used. So the version of the system image runs.
    pub damaged: bool,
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
        }
    }
}

impl Info {
    pub fn text(&self) -> String {
        let v = |v: Option<Version>| v.map_or(String::new(), |v| v.to_string());
        format!(
            "version={},before={},failed={},trial={},possible={},damaged={}",
            self.version,
            v(self.before),
            v(self.failed),
            u8::from(self.trial),
            u8::from(self.possible),
            u8::from(self.damaged)
        )
    }

    /// `None` without a version.
    pub fn read(text: &str) -> Option<Self> {
        let get = |name: &str| {
            let mut all = text.split(',').filter_map(|p| p.split_once('='));
            all.find(|(n, _)| *n == name).map(|(_, v)| v)
        };
        let version = |name| get(name).and_then(|v| v.parse().ok());
        Some(Info {
            version: version("version")?,
            before: version("before"),
            failed: version("failed"),
            trial: get("trial") == Some("1"),
            possible: get("possible") == Some("1"),
            damaged: get("damaged") == Some("1"),
        })
    }
}

/// From a running version to the process that started it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wish {
    /// Somebody uses this version, so it works.
    Keep,
    /// Try this one, which was just installed.
    Try(Version),
    /// Go back to the one before.
    Back,
}

impl Wish {
    pub fn text(self) -> String {
        match self {
            Wish::Keep => "keep".into(),
            Wish::Try(v) => format!("try {v}"),
            Wish::Back => "back".into(),
        }
    }

    pub fn read(text: &str) -> Option<Self> {
        match text {
            "keep" => Some(Wish::Keep),
            "back" => Some(Wish::Back),
            t => Some(Wish::Try(t.strip_prefix("try ")?.parse().ok()?)),
        }
    }
}

pub fn send(to: impl AsFd, text: &str) -> io::Result<()> {
    rustix::net::send(to, text.as_bytes(), SendFlags::NOSIGNAL)?;
    Ok(())
}

/// Waits for the next text. `None` when the other side is gone.
pub fn receive(from: impl AsFd) -> io::Result<Option<String>> {
    let mut data = [0; MAX];
    let (n, _) = rustix::net::recv(from, &mut data, RecvFlags::empty())?;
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
        };
        for i in [info, Info::default()] {
            assert_eq!(Info::read(&i.text()), Some(i));
        }
        // From a newer or an older one.
        let i = Info::read("new=1,version=1.2.3,trial=2").unwrap();
        assert_eq!((i.version, i.trial, i.before), (v("1.2.3"), false, None));
        assert_eq!(Info::read("before=1.2.3"), None);
        for w in [Wish::Keep, Wish::Back, Wish::Try(v("1.2.3"))] {
            assert_eq!(Wish::read(&w.text()), Some(w));
        }
        for bad in ["", "try", "try ", "try ..", "keep it"] {
            assert_eq!(Wish::read(bad), None);
        }
    }
}
