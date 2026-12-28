//! The public list of updates. Nobody signs it, so it only says what may exist. What is installed needs a signature.
//!
//! `page/releases.js` does the same in the browser.

use std::fmt;

use serde::Deserialize;

use crate::Version;
use crate::package::{SIZE_MAX, is_fingerprint};

/// The most entries that count.
const MOST: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Server,
    System,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Server => "server",
            Kind::System => "system",
        }
    }
}

/// The one that a person chose, for example `system 1.2.0`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Wanted {
    pub kind: Kind,
    pub version: Version,
}

impl fmt::Display for Wanted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.kind.name(), self.version)
    }
}

/// Only versions that are in the list: those of a tag.
impl std::str::FromStr for Wanted {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, ()> {
        let (kind, version) = s.split_once(' ').ok_or(())?;
        let kinds = [Kind::Server, Kind::System];
        let kind = kinds.into_iter().find(|k| k.name() == kind).ok_or(())?;
        let version: Version = version.parse()?;
        let wanted = Wanted { kind, version };
        version.is_tagged().then_some(wanted).ok_or(())
    }
}

/// The file of an update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

impl File {
    /// `None`: this cannot be one. The name becomes a part of an address, so it has no signs that mean something there.
    pub fn new(name: &str, size: u64, sha256: &str) -> Option<Self> {
        let letters = |c: u8| c.is_ascii_alphanumeric() || b"._-".contains(&c);
        let is_name = name.len() <= 128
            && name.ends_with(".update")
            && !name.starts_with('.')
            && name.bytes().all(letters);
        // The file has a list in it too.
        let is_size = (1..=SIZE_MAX + 65536).contains(&size);
        (is_name && is_size && is_fingerprint(sha256)).then(|| File {
            name: name.to_owned(),
            size,
            sha256: sha256.to_owned(),
        })
    }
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

/// What there is for this board. `None`: this is no list.
fn all(list: &[u8], board: &str) -> Option<Vec<(Release, Option<File>)>> {
    let list: List = serde_json::from_slice(list).ok()?;
    if list.format != 1 {
        return None;
    }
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
        let file = r.get("file").and_then(|f| {
            let text = |name| f.get(name)?.as_str();
            File::new(text("name")?, f.get("size")?.as_u64()?, text("sha256")?)
        });
        let ours = boards.iter().any(|b| b == board);
        ours.then_some((release, file))
    });
    Some(all.collect())
}

/// The one that a person chose, if it is in the list and newer than what runs. In it is no file when the list has none that can be right.
/// `None`: this is no list.
pub fn find(
    list: &[u8],
    board: &str,
    now: &Running,
    wanted: &Wanted,
) -> Option<Option<(Release, Option<File>)>> {
    let is_it = |r: &Release| (r.kind, r.version) == (wanted.kind, wanted.version) && r.is_new(now);
    Some(all(list, board)?.into_iter().find(|(r, _)| is_it(r)))
}

/// The newest ones for this device: a system, a server, or both if the server is newer than that in the system. `None`: this is no list.
pub fn newest(list: &[u8], board: &str, now: &Running) -> Option<Vec<Release>> {
    let (mut system, mut server) = (None::<Release>, None::<Release>);
    let all = all(list, board)?.into_iter().map(|(r, _)| r);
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
    fn only_a_new_version_with_a_sound_file_can_be_had() {
        let sum = "0123456789abcdef".repeat(4);
        let list = |file: &str| {
            format!(
                r#"{{ "format": 1, "releases": [
                {{ "kind": "system", "version": "1.2.0", "server": "1.2.0", "boards": ["other"], "file": {{ "name": "other.update", "size": 9, "sha256": "{sum}" }} }},
                {{ "kind": "system", "version": "1.2.0", "server": "1.2.0", "boards": ["sim"], "file": {file} }},
                {{ "kind": "system", "version": "1.0.0", "server": "1.2.0", "boards": ["sim"], "file": {file} }},
                {{ "kind": "system", "version": "1.3.0", "server": "0.9.0", "boards": ["sim"], "file": {file} }}
            ] }}"#
            )
        };
        let v = |s: &str| s.parse().unwrap();
        let now = Running {
            server: v("1.1.0"),
            system: Some(v("1.1.0")),
        };
        let ask =
            |list: &str, wanted: &str| find(list.as_bytes(), "sim", &now, &wanted.parse().unwrap());
        let file = |name: &str, size: &str, sum: &str| {
            list(&format!(
                r#"{{ "name": "{name}", "size": {size}, "sha256": "{sum}" }}"#
            ))
        };
        let good = file("gluur-1.2.0.update", "28004676", &sum);
        let found = ask(&good, "system 1.2.0").unwrap().unwrap();
        let is = File::new("gluur-1.2.0.update", 28004676, &sum);
        assert!(is.is_some());
        assert_eq!(found.1, is);
        // Not there, not newer, with an older server, and of the other kind.
        for no in [
            "system 1.2.1",
            "system 1.0.0",
            "system 1.3.0",
            "server 1.2.0",
        ] {
            assert_eq!(ask(&good, no), Some(None), "{no}");
        }
        assert_eq!(ask("null", "system 1.2.0"), None);
        for (name, size, sum) in [
            ("../x.update", "9", sum.as_str()),
            ("a/x.update", "9", &sum),
            (".update", "9", &sum),
            ("x%2f.update", "9", &sum),
            ("x y.update", "9", &sum),
            ("x.img", "9", &sum),
            ("x.update", "0", &sum),
            ("x.update", "-1", &sum),
            ("x.update", "99999999999", &sum),
            ("x.update", "\"9\"", &sum),
            ("x.update", "9", "00"),
            ("x.update", "9", &sum.to_uppercase()),
        ] {
            let found = ask(&file(name, size, sum), "system 1.2.0").unwrap();
            assert_eq!(found.unwrap().1, None, "{name} {size} {sum}");
        }
        assert_eq!(ask(&list("null"), "system 1.2.0").unwrap().unwrap().1, None);
        for bad in [
            "",
            "system",
            "other 1.0.0",
            "system 1.0.0+3.g1",
            "system 1.0.0 1.0.0",
            "system x",
        ] {
            assert!(bad.parse::<Wanted>().is_err(), "{bad}");
        }
        for good in ["system 1.0.0-rc.4", "server 1.0.0"] {
            assert_eq!(good.parse::<Wanted>().unwrap().to_string(), good);
        }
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
