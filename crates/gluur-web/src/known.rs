//! Guessing the password of one user from many addresses.
//!
//! The delay for each address does not help when somebody has many of them. So there is also one for each user, and it counts only for addresses
//! where this user never logged in. The owner is not slowed down at home, whoever guesses elsewhere.

use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::codes::BEFORE_US;
use crate::files;

/// An address counts for so long after a login, in seconds. The last one of each user has no end, for whoever logs in twice a year.
const REMEMBER: u64 = 30 * 86400;
/// One more login at the same address changes the file only when the time in it is older than this, because the card wears out.
const DAY: u64 = 86400;
/// For each user.
const PLACES: usize = 16;

/// Where users logged in. It stays over a restart, because an attack does too.
pub struct Known {
    file: PathBuf,
    /// For each user the last login is at the end.
    all: Vec<Place>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Place {
    user: String,
    address: IpAddr,
    /// Seconds since 1970, or 0 when the clock was wrong.
    last: u64,
}

#[derive(Default, Serialize, Deserialize)]
struct Stored {
    #[serde(default)]
    known: Vec<Place>,
}

impl Known {
    /// Without a good file nobody is known. That only means slower logins during an attack.
    pub fn load(state: &Path) -> Self {
        let file = state.join("known.toml");
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        let stored: Stored = toml::from_str(&text).unwrap_or_default();
        Known {
            file,
            all: stored.known,
        }
    }

    /// `now`: seconds since 1970. As long as the clock is wrong nothing is too old.
    pub fn has(&self, user: &str, address: IpAddr, now: u64) -> bool {
        let mut mine = self.all.iter().rev().filter(|p| p.user == user);
        let last = mine.next().is_some_and(|p| p.address == address);
        last || mine.any(|p| p.address == address && p.counts(now))
    }

    /// Somebody logged in. `is_user`: whether there still is a user with this id.
    pub fn add(&mut self, user: &str, address: IpAddr, now: u64, is_user: impl Fn(&str) -> bool) {
        let now = if now < BEFORE_US { 0 } else { now };
        let same = |p: &Place| p.user == user && p.address == address;
        if let Some(p) = self.all.iter().rfind(|p| p.user == user)
            && same(p)
            && (now == 0 || (p.last != 0 && now.abs_diff(p.last) < DAY))
        {
            return;
        }
        self.all.retain_mut(|p| {
            // From a time without a clock, or with one that was ahead: the time starts now.
            if now != 0 && (p.last == 0 || p.last > now) {
                p.last = now;
            }
            is_user(&p.user) && !same(p)
        });
        let mut later = HashSet::new();
        let mut i = self.all.len();
        while i > 0 {
            i -= 1;
            let p = &self.all[i];
            let is_last = p.user != user && later.insert(p.user.clone());
            if !is_last && !p.counts(now) {
                self.all.remove(i);
            }
        }
        // The oldest is in front.
        let mine = self.all.iter().filter(|p| p.user == user).count();
        if mine >= PLACES
            && let Some(i) = self.all.iter().position(|p| p.user == user)
        {
            self.all.remove(i);
        }
        self.all.push(Place {
            user: user.to_owned(),
            address,
            last: now,
        });
        self.store();
    }

    /// This user is gone.
    pub fn forget(&mut self, user: &str) {
        let before = self.all.len();
        self.all.retain(|p| p.user != user);
        if self.all.len() < before {
            self.store();
        }
    }

    fn store(&self) {
        let known = self.all.clone();
        let text = toml::to_string(&Stored { known }).unwrap_or_default();
        if let Err(e) = files::save(&self.file, text.as_bytes()) {
            crate::log(&format!("cannot store where people log in: {e}"));
        }
    }
}

impl Place {
    fn counts(&self, now: u64) -> bool {
        now < BEFORE_US || self.last == 0 || now < self.last.saturating_add(REMEMBER)
    }
}

/// Whose password somebody guesses at an address that is not known.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Whose {
    /// The id.
    User(String),
    /// Nobody has this name. It gets slow in the same way, otherwise anybody could find out who exists.
    Name(String),
}

impl Whose {
    pub fn name(name: &str) -> Self {
        Whose::Name(name.trim().to_lowercase().chars().take(64).collect())
    }
}

/// Wrong passwords for each user, from all addresses that are not known together.
#[derive(Default)]
pub struct Guesses {
    all: HashMap<Whose, Guess>,
}

struct Guess {
    wrong: u32,
    last: Instant,
}

impl Guesses {
    const FREE: u32 = 10;
    const EVERY: Duration = Duration::from_secs(30);
    const FORGET: Duration = Duration::from_secs(3600);
    /// Names that nobody has. Users always have room.
    const NAMES: usize = 1024;

    /// How long the next try has to wait.
    pub fn wait(&self, whose: &Whose, now: Instant) -> Option<Duration> {
        let g = self.all.get(whose).filter(|g| g.wrong >= Self::FREE)?;
        let end = g.last + Self::EVERY;
        (now < end).then(|| end - now)
    }

    /// The next try begins, right or wrong. So tries that came in together do not all get in.
    pub fn begins(&mut self, whose: &Whose, now: Instant) {
        if let Some(g) = self.all.get_mut(whose).filter(|g| g.wrong >= Self::FREE) {
            g.last = now;
        }
    }

    /// Whether from now on it is slow.
    pub fn wrong(&mut self, whose: Whose, now: Instant) -> bool {
        self.all.retain(|_, g| now < g.last + Self::FORGET);
        let is_name = |w: &Whose| matches!(w, Whose::Name(_));
        if is_name(&whose) && !self.all.contains_key(&whose) {
            let names = self.all.iter().filter(|(w, _)| is_name(w));
            if names.clone().count() >= Self::NAMES
                && let Some((w, _)) = names.min_by_key(|(_, g)| (g.wrong, g.last))
            {
                let w = w.clone();
                self.all.remove(&w);
            }
        }
        let g = self.all.entry(whose).or_insert(Guess {
            wrong: 0,
            last: now,
        });
        g.wrong = g.wrong.saturating_add(1);
        g.last = now;
        g.wrong == Self::FREE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::{hex, random};

    fn ip(n: u8) -> IpAddr {
        IpAddr::from([192, 0, 2, n])
    }

    #[test]
    fn addresses_are_known_for_thirty_days_and_after_a_restart() {
        let dir = std::env::temp_dir().join(format!("gluur-known-{}", hex(&random::<8>())));
        std::fs::create_dir(&dir).unwrap();
        let now = BEFORE_US + 1000;
        let mut k = Known::load(&dir);
        assert!(!k.has("a", ip(1), now));
        // The clock is wrong at first. What is known then does not get lost when it is right.
        k.add("a", ip(1), 5, |_| true);
        assert!(k.has("a", ip(1), 5) && k.has("a", ip(1), now));
        k.add("a", ip(2), now, |_| true);
        let mut k = Known::load(&dir);
        assert!(k.has("a", ip(1), now) && k.has("a", ip(2), now));
        assert!(!k.has("b", ip(1), now), "each user apart");
        assert!(!k.has("a", ip(1), now + REMEMBER));
        assert!(k.has("a", ip(2), now + 9 * REMEMBER), "the last one stays");
        assert!(k.has("a", ip(1), 5), "without a clock nothing is too old");
        // A login on the same day changes no file.
        std::fs::remove_file(&k.file).unwrap();
        k.add("a", ip(2), now + 60, |_| true);
        assert!(!k.file.exists());
        k.add("a", ip(2), now + 2 * DAY, |_| true);
        assert!(k.has("a", ip(2), now + REMEMBER));
        // Not without end, and one user does not push out another one.
        k.add("b", ip(1), now, |_| true);
        for n in 10..60 {
            k.add("a", ip(n), now, |_| true);
        }
        assert_eq!(k.all.len(), PLACES + 1);
        assert!(k.has("b", ip(1), now) && k.has("a", ip(59), now) && !k.has("a", ip(10), now));
        // What is too old goes, except the last one of each user.
        let later = now + 2 * REMEMBER;
        k.add("b", ip(2), later, |_| true);
        assert_eq!(k.all.len(), 2);
        assert!(k.has("b", ip(2), later) && k.has("a", ip(59), later) && !k.has("b", ip(1), later));
        // Back at an older address that one is the last.
        k.add("b", ip(3), later, |_| true);
        k.add("b", ip(2), later, |_| true);
        assert!(Known::load(&dir).has("b", ip(2), later + REMEMBER));
        // Those of a user who is gone go too.
        k.forget("a");
        assert!(!Known::load(&dir).has("a", ip(59), later));
        k.add("c", ip(2), later, |u| u == "c");
        assert_eq!(k.all.len(), 1);
        // A damaged file is an empty one.
        std::fs::write(&k.file, "known = 3").unwrap();
        assert!(Known::load(&dir).all.is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn many_guesses_get_one_try_in_thirty_seconds() {
        let (mut g, now) = (Guesses::default(), Instant::now());
        let anna = Whose::User("a".into());
        for n in 1..=Guesses::FREE {
            assert_eq!(g.wait(&anna, now), None);
            assert_eq!(g.wrong(anna.clone(), now), n == Guesses::FREE);
        }
        assert_eq!(g.wait(&anna, now), Some(Guesses::EVERY));
        assert_eq!(g.wait(&Whose::name("other"), now), None);
        let later = now + Guesses::EVERY;
        assert_eq!(g.wait(&anna, later), None);
        g.begins(&anna, later);
        assert!(g.wait(&anna, later).is_some());
        // Many names do not fill the memory, and do not help to forget a user or a name that is tried often.
        let often = Whose::name(" Often ");
        for _ in 0..Guesses::FREE {
            g.wrong(often.clone(), later);
        }
        for n in 0..3000 {
            g.wrong(Whose::name(&n.to_string()), later);
        }
        assert_eq!(g.all.len(), Guesses::NAMES + 1);
        assert!(g.wait(&anna, later).is_some() && g.wait(&Whose::name("often"), later).is_some());
        assert_eq!(g.wait(&anna, later + Guesses::EVERY), None);
        g.wrong(Whose::name("x"), later + Guesses::FORGET);
        assert_eq!(g.all.len(), 1);
    }
}
