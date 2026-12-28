//! How the device gets an update that a person chose, in three steps. Each one is a process of its own that opens one connection and then loses
//! the right to open another. So what a site answers can never lead the process that reads it to another place.
//!
//! 1. It reads the public list. The version must be in it, for this board, and newer than what runs.
//! 2. It asks GitHub for the file at a path that is made from the version and the name in the list.
//! 3. It gets the file from the place in that answer.
//!
//! The starting process hands the result of each step to the next one, and checks it. The web role only says which version it wants, and gets
//! two lines and the file. Lines begin with `ok`, `data`, or `no` and a word that says why not.

use std::fmt;
use std::time::{Duration, Instant};

use gluur_look::{Place, Problem, Trouble};
use gluur_update::releases::{File, Wanted};

/// What a process does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Task {
    List(Wanted),
    Ask(Wanted, File),
    Get(u64, Place),
}

/// What it found, for the starting process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    File(File),
    Place(Place),
}

impl Task {
    /// The site.
    pub fn host(&self) -> &str {
        match self {
            Task::List(_) => gluur_look::LIST,
            Task::Ask(..) => gluur_look::FILES,
            Task::Get(_, place) => place.host(),
        }
    }

    /// The longest time for it. A file of 28 MB may take a while.
    pub fn time(&self) -> Duration {
        Duration::from_secs(match self {
            Task::Get(..) => 3600,
            _ => 60,
        })
    }

    pub fn read(text: &str) -> Option<Self> {
        let words: Vec<&str> = text.split(' ').collect();
        match words[..] {
            ["list", kind, version] => Some(Task::List(format!("{kind} {version}").parse().ok()?)),
            ["ask", kind, version, size, sum, name] => {
                let wanted = format!("{kind} {version}").parse().ok()?;
                Some(Task::Ask(wanted, File::new(name, size.parse().ok()?, sum)?))
            }
            ["get", size, host, path] => {
                Some(Task::Get(size.parse().ok()?, Place::new(host, path)?))
            }
            _ => None,
        }
    }

    /// What comes after it, if this is an answer to it.
    pub fn next(&self, found: Found) -> Option<Self> {
        match (self, found) {
            (Task::List(w), Found::File(f)) => Some(Task::Ask(*w, f)),
            (Task::Ask(_, f), Found::Place(p)) => Some(Task::Get(f.size, p)),
            _ => None,
        }
    }
}

impl fmt::Display for Task {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Task::List(w) => write!(f, "list {w}"),
            Task::Ask(w, i) => write!(f, "ask {w} {} {} {}", i.size, i.sha256, i.name),
            Task::Get(size, p) => write!(f, "get {size} {} {}", p.host(), p.path()),
        }
    }
}

impl Found {
    pub fn read(text: &str) -> Option<Self> {
        let words: Vec<&str> = text.split(' ').collect();
        match words[..] {
            ["file", size, sum, name] => {
                Some(Found::File(File::new(name, size.parse().ok()?, sum)?))
            }
            ["place", host, path] => Some(Found::Place(Place::new(host, path)?)),
            _ => None,
        }
    }
}

impl fmt::Display for Found {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Found::File(i) => write!(f, "file {} {} {}", i.size, i.sha256, i.name),
            Found::Place(p) => write!(f, "place {} {}", p.host(), p.path()),
        }
    }
}

/// The path of a file on the site of [`gluur_look::FILES`].
pub fn path(wanted: &Wanted, file: &File) -> String {
    let (version, name) = (wanted.version, &file.name);
    format!("/gluur/gluur/releases/download/v{version}/{name}")
}

/// Why it does not go on.
#[derive(Debug)]
pub enum Why {
    Site(Problem),
    /// The list does not have this version for this device any more, or it is not newer.
    Unlisted,
    /// The list does not say where the file is.
    NoFile,
}

impl Why {
    pub fn word(&self) -> &'static str {
        match self {
            Why::Site(p) => p.trouble.word(),
            Why::Unlisted => "unlisted",
            Why::NoFile => "no-file",
        }
    }
}

impl fmt::Display for Why {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Why::Site(p) => p.fmt(f),
            Why::Unlisted => f.write_str("the list does not have this version for this device"),
            Why::NoFile => f.write_str("the list does not say which file it is"),
        }
    }
}

impl From<Problem> for Why {
    fn from(p: Problem) -> Self {
        Why::Site(p)
    }
}

impl Why {
    pub fn no_list() -> Self {
        Why::Site(Problem::new(Trouble::Site, "this is no list of updates"))
    }
}

/// A web role that was taken over must not make us knock at the sites again and again, and nobody needs more tries.
#[derive(Default)]
pub struct Tries(Vec<Instant>);

const TRIES: usize = 8;
const WITHIN: Duration = Duration::from_secs(900);

impl Tries {
    /// Whether there may be another one now. Then it counts.
    pub fn one_more(&mut self, now: Instant) -> bool {
        self.0
            .retain(|t| now.saturating_duration_since(*t) < WITHIN);
        let may = self.0.len() < TRIES;
        if may {
            self.0.push(now);
        }
        may
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_step_leads_only_to_the_next_one() {
        let sum = "0123456789abcdef".repeat(4);
        let wanted: Wanted = "system 1.2.0-rc.4".parse().unwrap();
        let file = File::new("gluur-1.2.0.update", 1234, &sum).unwrap();
        let address = "https://x.githubusercontent.com/a?b=c";
        let place = Place::from_address(address).unwrap();
        assert_eq!(
            path(&wanted, &file),
            "/gluur/gluur/releases/download/v1.2.0-rc.4/gluur-1.2.0.update"
        );
        let list = Task::List(wanted);
        let ask = list.next(Found::File(file.clone())).unwrap();
        let get = ask.next(Found::Place(place.clone())).unwrap();
        for t in [&list, &ask, &get] {
            assert_eq!(Task::read(&t.to_string()), Some(t.clone()));
        }
        assert_eq!(ask, Task::Ask(wanted, file.clone()));
        assert_eq!(get, Task::Get(1234, place.clone()));
        let hosts = [&list, &ask, &get].map(Task::host);
        let expected = ["gluur.github.io", "github.com", "x.githubusercontent.com"];
        assert_eq!(hosts, expected);
        let (f, p) = (Found::File(file), Found::Place(place));
        for x in [&f, &p] {
            assert_eq!(Found::read(&x.to_string()), Some(x.clone()));
        }
        assert_eq!(list.next(p.clone()), None);
        assert_eq!(ask.next(f.clone()), None);
        assert_eq!(get.next(f), None);
        assert_eq!(get.next(p), None);
        for bad in [
            "",
            "list",
            "list system 1.0.0 x",
            "list system 1.0.0+1",
            "ask system 1.0.0 1 00 x.update",
            "get 1 example.com /",
            "get 1 x.githubusercontent.com a",
            "get x x.githubusercontent.com /a",
        ] {
            assert_eq!(Task::read(bad), None, "{bad}");
        }
        assert_eq!(Found::read("place example.com /"), None);
        assert_eq!(Found::read(&format!("file 1 {sum} ../x.update")), None);
    }

    #[test]
    fn nobody_can_ask_the_sites_again_and_again() {
        let (mut tries, now) = (Tries::default(), Instant::now());
        for _ in 0..TRIES {
            assert!(tries.one_more(now));
        }
        assert!(!tries.one_more(now));
        assert!(!tries.one_more(now + WITHIN / 2));
        assert!(tries.one_more(now + WITHIN));
    }
}
