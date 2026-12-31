//! Who sets the clock of the device. The system around the server does it, with time servers (NTP). We write down what an administrator wants,
//! and the system says how it goes. See notes/time.md for both files.

use std::net::{Ipv4Addr, Ipv6Addr};
use std::num::NonZeroU16;

/// What the system uses when nobody chose a server.
pub const DEFAULT: &str = "pool.ntp.org";
/// So many servers there can be.
pub const SERVERS: usize = 4;
/// Longer than each of the two files can be.
pub const FILE_MAX: usize = 4096;

/// What somebody chose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub automatic: bool,
    /// Also use the time servers that the router names (DHCP option 42). It has a file of its own, so it is not in [`Settings::text`].
    pub dhcp: bool,
    /// None: the default.
    servers: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            automatic: true,
            dhcp: true,
            servers: Vec::new(),
        }
    }
}

impl Settings {
    /// `None` if one of them cannot be a server, or if there are too many. The same one twice counts once.
    pub fn new(automatic: bool, given: &[String]) -> Option<Self> {
        let mut servers: Vec<String> = Vec::new();
        for name in given {
            if !is_server(name) {
                return None;
            }
            if !servers.iter().any(|s| s.eq_ignore_ascii_case(name)) {
                servers.push(name.clone());
            }
        }
        if servers == [DEFAULT] {
            servers.clear();
        }
        (servers.len() <= SERVERS).then_some(Settings {
            automatic,
            dhcp: true,
            servers,
        })
    }

    /// Somebody chose servers.
    pub fn has_own(&self) -> bool {
        !self.servers.is_empty()
    }

    /// Those that count, so the default if there are no others.
    pub fn servers(&self) -> Vec<&str> {
        match &self.servers[..] {
            [] => vec![DEFAULT],
            all => all.iter().map(String::as_str).collect(),
        }
    }

    /// As in the file for the system.
    pub fn text(&self) -> String {
        let mut text = format!("ntp {}\n", if self.automatic { "on" } else { "off" });
        for s in &self.servers {
            text += &format!("server {s}\n");
        }
        text
    }

    /// `None` if it is anything else than what [`Settings::text`] makes.
    pub fn read(text: &str) -> Option<Self> {
        let mut lines = text.strip_suffix('\n')?.split('\n');
        let automatic = match lines.next()? {
            "ntp on" => true,
            "ntp off" => false,
            _ => return None,
        };
        let servers: Option<Vec<_>> = lines
            .map(|l| l.strip_prefix("server ").map(str::to_owned))
            .collect();
        Self::new(automatic, &servers?)
    }
}

/// A host name or an IPv4 address, both also with a port, or an IPv6 address. The system refuses the whole file when one of them is anything
/// else, so this must never take more than it does.
pub fn is_server(name: &str) -> bool {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b".:-".contains(&b);
    if name.len() > 253 || !name.bytes().all(plain) {
        return false;
    }
    let host = match name.split_once(':') {
        Some((_, rest)) if rest.contains(':') => return name.parse::<Ipv6Addr>().is_ok(),
        Some((host, port)) => {
            let digits = !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit());
            if !digits || port.parse::<NonZeroU16>().is_err() {
                return false;
            }
            host
        }
        None => name,
    };
    let label = |l: &str| (1..=63).contains(&l.len()) && !l.starts_with('-') && !l.ends_with('-');
    let last = host.rsplit('.').next().unwrap_or_default();
    // With a number at the end it is an address, and then it must be a whole one.
    let numbers = last.bytes().all(|b| b.is_ascii_digit());
    host.split('.').all(label) && (!numbers || host.parse::<Ipv4Addr>().is_ok())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// The clock is in step with a server.
    Synced,
    /// No server has answered yet.
    Waiting,
    Off,
}

impl Step {
    const ALL: [Step; 3] = [Step::Synced, Step::Waiting, Step::Off];

    pub fn word(self) -> &'static str {
        match self {
            Step::Synced => "synced",
            Step::Waiting => "waiting",
            Step::Off => "off",
        }
    }
}

/// How it goes, from the system.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub step: Step,
    /// When a server gave a good answer last, in seconds since 1970.
    pub checked: Option<u32>,
    /// Which one that was.
    pub server: Option<String>,
}

impl Status {
    /// Lines that we do not know do not matter. `None`: nobody knows how it goes.
    pub fn read(text: &str) -> Option<Self> {
        let value = |name: &str| {
            let mut lines = text.lines().filter_map(|l| l.split_once(' '));
            lines.find(|(n, _)| *n == name).map(|(_, v)| v.trim())
        };
        let state = value("state")?;
        Some(Status {
            step: Step::ALL.into_iter().find(|s| s.word() == state)?,
            checked: value("checked").and_then(|v| v.parse().ok()),
            server: value("server").filter(|s| is_server(s)).map(str::to_owned),
        })
    }

    pub(crate) fn text(&self) -> String {
        let mut text = format!("state {}\n", self.step.word());
        if let Some(c) = self.checked {
            text += &format!("checked {c}\n");
        }
        if let Some(s) = &self.server {
            text += &format!("server {s}\n");
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| (*n).to_owned()).collect()
    }

    #[test]
    fn only_names_and_addresses_are_servers() {
        let long = format!("{}.example", "a.".repeat(122) + "b");
        for good in [
            "pool.ntp.org",
            "0.nl.pool.ntp.org",
            "localhost",
            "192.0.2.1",
            "2001:db8::1",
            "::ffff:192.0.2.1",
            "time.example:1234",
            "192.0.2.1:65535",
            "xn--bcher-kva.example",
            "a-b.example",
            &long,
        ] {
            assert!(is_server(good), "{good}");
        }
        for bad in [
            "",
            "-x",
            "-p",
            "x-",
            "a b",
            "a\nb",
            "a\n",
            "a;b",
            "$(x)",
            "a..b",
            ".a",
            "a.",
            "192.0.2.256",
            "192.0.2",
            "1",
            "a:b",
            "keyno:1:x",
            "a:",
            ":123",
            "a:0",
            "a:65536",
            "a:+5",
            "192.0.2.256:123",
            "2001:db8::g",
            ":",
            "[2001:db8::1]",
            "fe80::1%eth0",
            "b\u{fc}cher.example",
            "a_b",
            "http://a",
            &"a".repeat(64),
            &format!("{long}x"),
        ] {
            assert!(!is_server(bad), "{bad:?}");
        }
    }

    #[test]
    fn settings_come_back_as_they_were() {
        let four = names(&["a", "b.example", "192.0.2.1", "2001:db8::1"]);
        for (automatic, servers, text) in [
            (true, vec![], "ntp on\n"),
            (false, vec![], "ntp off\n"),
            (true, names(&["pool.ntp.org"]), "ntp on\n"),
            (true, names(&["a", "A"]), "ntp on\nserver a\n"),
            (
                false,
                four.clone(),
                "ntp off\nserver a\nserver b.example\nserver 192.0.2.1\nserver 2001:db8::1\n",
            ),
        ] {
            let s = Settings::new(automatic, &servers).unwrap();
            assert_eq!(s.text(), text);
            assert_eq!(Settings::read(text), Some(s));
        }
        assert_eq!(Settings::default().servers(), ["pool.ntp.org"]);
        // The system takes no longer file.
        let longest = |n| format!("{n}{}", ".a".repeat(126));
        let longest: Vec<_> = (0..4).map(|n| longest(["a", "b", "c", "d"][n])).collect();
        let text = Settings::new(false, &longest).unwrap().text();
        assert!(text.len() > 1000 && text.len() <= 1100, "{}", text.len());
        let five = [&four[..], &names(&["c"])].concat();
        assert_eq!(Settings::new(true, &five), None);
        for bad in [
            "",
            "\n",
            "ntp on",
            "ntp\n",
            "ntp on\n\n",
            "on\n",
            "server a\nntp on\n",
            "ntp on\nserver -x\n",
            "ntp on\nserver a b\n",
            "ntp on\nserver a\nserver b\nserver c\nserver d\nserver e\n",
        ] {
            assert_eq!(Settings::read(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn the_system_says_how_it_goes() {
        let s = Status::read(
            "state synced\nchecked 1798400000\noffset -0.004\nserver 192.0.2.1\nnew thing\n",
        );
        let s = s.unwrap();
        assert_eq!((s.step, s.checked), (Step::Synced, Some(1_798_400_000)));
        assert_eq!(s.server.as_deref(), Some("192.0.2.1"));
        assert_eq!(Status::read(&s.text()), Some(s));
        let s = Status::read("state waiting\nchecked soon\nserver <b>\n").unwrap();
        assert_eq!((s.step, s.checked, s.server), (Step::Waiting, None, None));
        for bad in ["", "state\n", "state fine\n", "checked 5\n"] {
            assert_eq!(Status::read(bad), None, "{bad:?}");
        }
    }
}
