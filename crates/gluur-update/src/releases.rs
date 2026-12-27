//! The public list of updates. Nobody signs it, so it only says what may exist. What is installed needs a signature.
//!
//! `page/releases.js` does the same in the browser.

use std::fmt;

use serde::Deserialize;

use crate::Version;

/// The most entries that count.
const MOST: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Server,
    System,
}

/// A version that the owner may get.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Release {
    pub kind: Kind,
    pub version: Version,
    /// The version of the server in it.
    pub server: Version,
}

/// What runs now.
#[derive(Debug, Clone, Copy)]
pub struct Running {
    pub server: Version,
    pub system: Option<Version>,
}

impl Release {
    /// Whether this device could install it, and it is newer than what runs.
    pub fn is_new(&self, now: &Running) -> bool {
        let running = match self.kind {
            Kind::Server => Some(now.server),
            Kind::System => now.system,
        };
        // Somebody with a normal version does not want one that is not finished.
        let early = self.version.is_early() || self.server.is_early();
        running.is_some_and(|r| self.version > r && (!early || r.is_early()))
            && self.server >= now.server
            && self.version.is_tagged()
            && self.server.is_tagged()
    }
}

impl fmt::Display for Release {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind {
            Kind::Server => write!(f, "server {}", self.version),
            Kind::System => write!(f, "system {} {}", self.version, self.server),
        }
    }
}

/// Reads what `Display` writes.
impl std::str::FromStr for Release {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, ()> {
        let words: Vec<&str> = s.split(' ').collect();
        let (kind, version, server) = match words[..] {
            ["server", v] => (Kind::Server, v, v),
            ["system", v, s] => (Kind::System, v, s),
            _ => return Err(()),
        };
        Ok(Release {
            kind,
            version: version.parse()?,
            server: server.parse()?,
        })
    }
}

#[derive(Deserialize)]
struct List {
    format: u32,
    releases: Vec<serde_json::Value>,
}

/// The newest ones for this device: a system, a server, or both if the server is newer than that in the system. `None`: this is no list.
pub fn newest(list: &[u8], board: &str, now: &Running) -> Option<Vec<Release>> {
    let list: List = serde_json::from_slice(list).ok()?;
    if list.format != 1 {
        return None;
    }
    let (mut system, mut server) = (None::<Release>, None::<Release>);
    // One entry that we do not understand must not hide the others.
    let all = list.releases.iter().take(MOST).filter_map(|r| {
        let version = |name| r.get(name)?.as_str()?.parse::<Version>().ok();
        let boards = r.get("boards")?.as_array()?;
        let (kind, inside) = match r.get("kind")?.as_str()? {
            "server" => (Kind::Server, "version"),
            "system" => (Kind::System, "server"),
            _ => return None,
        };
        let release = Release {
            kind,
            version: version("version")?,
            server: version(inside)?,
        };
        boards.iter().any(|b| b == board).then_some(release)
    });
    for r in all.filter(|r| r.is_new(now)) {
        let best = match r.kind {
            Kind::Server => &mut server,
            Kind::System => &mut system,
        };
        if best.is_none_or(|b| r.version > b.version) {
            *best = Some(r);
        }
    }
    if let (Some(a), Some(b)) = (system, server)
        && b.version <= a.server
    {
        server = None;
    }
    Some(system.into_iter().chain(server).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(list: &str, server: &str, system: Option<&str>) -> Option<Vec<String>> {
        let now = Running {
            server: server.parse().unwrap(),
            system: system.map(|s| s.parse().unwrap()),
        };
        let all = newest(list.as_bytes(), "sim", &now)?;
        for r in &all {
            assert_eq!(r.to_string().parse(), Ok(*r));
        }
        Some(all.iter().map(Release::to_string).collect())
    }

    /// The first people get a candidate, and must hear of the release after it.
    #[test]
    fn a_candidate_hears_of_the_release() {
        let list = r#"{ "format": 1, "releases": [
            { "kind": "system", "version": "V", "server": "V", "boards": ["sim"] },
            { "kind": "server", "version": "V", "boards": ["sim"] }
        ] }"#;
        for (new, is_news) in [
            ("0.1.0", true),
            ("0.1.1", true),
            ("0.2.0", true),
            ("0.1.0-rc.2", true),
            ("0.1.0-rc.1", false),
            ("0.1.0-dev.99", false),
        ] {
            let list = list.replace('V', new);
            let all = found(&list, "0.1.0-rc.1", Some("0.1.0-rc.1")).unwrap();
            let system = format!("system {new} {new}");
            assert_eq!(all, if is_news { vec![system] } else { vec![] }, "{new}");
            let all = found(&list, "0.1.0-rc.1", None).unwrap();
            assert_eq!(all.len(), usize::from(is_news), "{new}");
        }
    }

    #[test]
    fn the_newest_ones_for_this_device_are_found() {
        let list = r#"{ "format": 1, "more": 3, "releases": [
            { "kind": "system", "version": "1.1.0", "server": "2.0.0", "boards": ["sim"] },
            { "kind": "system", "version": "1.2.0", "server": "2.0.0", "boards": ["other", "sim"], "url": "x" },
            { "kind": "system", "version": "1.3.0-dev.1", "server": "2.0.0", "boards": ["sim"] },
            { "kind": "system", "version": "7.0.0", "server": "2.0.0", "boards": ["other"] },
            { "kind": "system", "version": "7.0.0", "server": "0.1.0", "boards": ["sim"] },
            { "kind": "system", "version": "7.0.0+1.x", "server": "2.0.0", "boards": ["sim"] },
            { "kind": "server", "version": "2.0.1", "boards": ["sim"] },
            { "kind": "server", "version": "2.0.2/../x", "boards": ["sim"] },
            { "kind": "other", "version": "9.0.0", "boards": ["sim"] },
            null, 3, [], {}, { "kind": 1, "version": 1, "boards": 1 }
        ] }"#;
        let ask = |server, system| found(list, server, system).unwrap();
        assert_eq!(
            ask("1.0.0", Some("1.0.0")),
            ["system 1.2.0 2.0.0", "server 2.0.1"]
        );
        assert_eq!(ask("1.0.0", None), ["server 2.0.1"]);
        assert_eq!(
            ask("1.0.0", Some("1.3.0-dev.0"))[0],
            "system 1.3.0-dev.1 2.0.0"
        );
        assert_eq!(ask("2.0.1", Some("1.0.0")), [""; 0]);
        assert_eq!(ask("2.0.0", Some("1.2.0")), ["server 2.0.1"]);
        let one = list.replace("2.0.1", "2.0.0");
        assert_eq!(
            found(&one, "1.0.0", Some("1.0.0")).unwrap(),
            ["system 1.2.0 2.0.0"]
        );
    }

    #[test]
    fn what_is_no_list_is_refused() {
        let deep = "[".repeat(60000);
        for bad in [
            "",
            "null",
            "[]",
            "{}",
            r#"{"format":2,"releases":[]}"#,
            r#"{"format":1}"#,
            "<html>",
            &deep,
        ] {
            assert_eq!(found(bad, "1.0.0", None), None);
        }
        assert_eq!(
            found(r#"{"format":1,"releases":[]}"#, "1.0.0", None),
            Some(vec![])
        );
        for bad in [
            "",
            "server",
            "server x",
            "server 1.0.0 1.0.0",
            "system 1.0.0",
            "x 1.0.0",
        ] {
            assert!(bad.parse::<Release>().is_err());
        }
    }
}
