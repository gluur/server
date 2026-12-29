//! The name of the device. An administrator chooses it, the system around the server applies it and announces it in the network, and says which
//! one it got. See notes/hostname.md for the files.

use crate::screen::Place;

/// A part of a name in the network has at most so many letters.
pub const LENGTH: usize = 63;

/// Letters, digits and `-` inside. The same for the page and for gluur.toml.
pub fn is_name(s: &str) -> bool {
    (1..=LENGTH).contains(&s.len())
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && !s.starts_with('-')
        && !s.ends_with('-')
}

/// A name that somebody chose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hostname(String);

impl Hostname {
    pub fn new(name: &str) -> Option<Self> {
        is_name(name).then(|| Hostname(name.to_owned()))
    }

    /// `None` if it is anything else than what [`Hostname::text`] makes.
    pub fn read(text: &str) -> Option<Self> {
        Self::new(text.strip_suffix('\n')?)
    }

    pub fn name(&self) -> &str {
        &self.0
    }

    /// As in the file for the system.
    pub fn text(&self) -> String {
        format!("{}\n", self.0)
    }
}

/// How the device is called.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Naming {
    /// `None`: nobody chose one.
    pub chosen: Option<Hostname>,
    /// What the system uses then. `None`: it does not say so, so it does not take a name from us.
    pub default: Option<Hostname>,
    /// What the system announces now, like `gluur-2.local`, or nothing.
    pub used: String,
}

impl Naming {
    /// Finds the default in what the system says. Lines that we do not know do not matter.
    pub fn default_in(text: &str) -> Option<Hostname> {
        let name = text.lines().find_map(|l| l.strip_prefix("default "))?;
        Hostname::new(name)
    }

    /// The name that the device should have.
    pub fn wanted(&self) -> Option<&Hostname> {
        self.chosen.as_ref().or(self.default.as_ref())
    }

    /// Whether the system announces the name that it should, perhaps with a number because another device has the same.
    pub fn is_settled(&self) -> bool {
        let used = self.used.to_ascii_lowercase();
        let (Some(name), Some(used)) = (self.wanted(), used.strip_suffix(".local")) else {
            return false;
        };
        let rest = used.strip_prefix(&name.name().to_ascii_lowercase());
        rest.is_some_and(|r| {
            let number = r.strip_prefix('-').unwrap_or_default();
            r.is_empty() || !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit())
        })
    }

    pub(crate) fn texts(&self) -> [&str; 3] {
        [
            self.chosen.as_ref().map_or("", Hostname::name),
            self.default.as_ref().map_or("", Hostname::name),
            &self.used,
        ]
    }

    pub(crate) fn from_texts([chosen, default, used]: [String; 3]) -> Option<Self> {
        let name = |t: &str| match t {
            "" => Some(None),
            t => Hostname::new(t).map(Some),
        };
        let good = used.is_empty() || Place::is_name(&used);
        good.then_some(Naming {
            chosen: name(&chosen)?,
            default: name(&default)?,
            used,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_can_be_a_name_counts() {
        let long = "a".repeat(LENGTH);
        for good in ["a", "kvm-1", "KVM", "7", "a--b", &long] {
            let h = Hostname::new(good).unwrap();
            assert_eq!(Hostname::read(&h.text()), Some(h));
        }
        let long = "a".repeat(LENGTH + 1);
        for bad in [
            "", "-a", "a-", "-", "a b", "a.b", "a_b", "a\n", "a\0", "\u{e9}", "a/b", "$(x)", &long,
        ] {
            assert_eq!(Hostname::new(bad), None, "{bad:?}");
        }
        for bad in ["", "\n", "a", "a\n\n", "a\nb\n", " a\n", "a\r\n"] {
            assert_eq!(Hostname::read(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn the_system_says_what_it_would_use() {
        let read = |t| Naming::default_in(t).map(|n| n.0);
        assert_eq!(read("default gluur-1a2b\n").as_deref(), Some("gluur-1a2b"));
        assert_eq!(read("later 1\ndefault a\n").as_deref(), Some("a"));
        for bad in ["", "default\n", "default \n", "default -a\n", "a\n"] {
            assert_eq!(read(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_number_for_a_name_that_is_taken_is_no_other_name() {
        let is = |chosen: &str, used: &str| {
            let naming = Naming {
                chosen: Hostname::new(chosen),
                default: Hostname::new("gluur"),
                used: used.into(),
            };
            naming.is_settled()
        };
        for (chosen, used) in [
            ("kvm", "kvm.local"),
            ("KVM", "kvm.local"),
            ("kvm", "kvm-2.local"),
            ("kvm-1", "kvm-1-12.local"),
            ("", "gluur-2.local"),
        ] {
            assert!(is(chosen, used), "{chosen} {used}");
        }
        for (chosen, used) in [
            ("kvm", ""),
            ("kvm", "gluur.local"),
            ("kvm", "kvm2.local"),
            ("kvm", "kvm-.local"),
            ("kvm", "kvm-b.local"),
            ("kvm", "kvm.example.org"),
        ] {
            assert!(!is(chosen, used), "{chosen} {used}");
        }
    }
}
