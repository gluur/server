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

/// A name that ends with `-` and a number, in two parts. With a 0 in front it is no number.
fn numbered(name: &str) -> Option<(&str, u32)> {
    let (start, number) = name.rsplit_once('-')?;
    let good = !number.starts_with('0') && number.bytes().all(|b| b.is_ascii_digit());
    Some((start, number.parse().ok().filter(|_| good)?))
}

/// Whether avahi can come to `used` when others have `name`. It adds `-2`, or counts on from the number that is there already: `kvm`, `kvm-2`,
/// `kvm-3`. What stands before the number is cut when the whole would be too long. Both are in small letters.
fn is_instead(used: &str, name: &str) -> bool {
    let Some((start, number)) = numbered(used) else {
        return false;
    };
    let (own, before) = numbered(name).unwrap_or((name, 1));
    let digits = used.len() - start.len();
    number > before && start == &own[..own.len().min(LENGTH - digits)]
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

    /// Whether the system announces the name that it should, or the one that it takes instead because another device has that.
    pub fn is_settled(&self) -> bool {
        let used = self.used.to_ascii_lowercase();
        let (Some(name), Some(used)) = (self.wanted(), used.strip_suffix(".local")) else {
            return false;
        };
        let name = name.name().to_ascii_lowercase();
        used == name || is_instead(used, &name)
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
    fn a_name_instead_of_one_that_is_taken_is_no_other_name() {
        let is = |chosen: &str, used: &str| {
            let naming = Naming {
                chosen: Hostname::new(chosen),
                default: Hostname::new("gluur"),
                used: used.into(),
            };
            naming.is_settled()
        };
        // As avahi 0.8 and later make them, by its source.
        for (chosen, used) in [
            ("kvm", "kvm.local"),
            ("KVM", "kvm.local"),
            ("kvm", "kvm-2.local"),
            ("kvm", "KVM-13.local"),
            ("kvm-1", "kvm-1.local"),
            ("kvm-1", "kvm-2.local"),
            ("kvm-1", "kvm-3.local"),
            ("kvm-9", "kvm-10.local"),
            ("kvm-01", "kvm-01-2.local"),
            ("kvm-0", "kvm-0-2.local"),
            ("kvm1", "kvm1-2.local"),
            ("7", "7-2.local"),
            ("a-1-1", "a-1-2.local"),
            ("a--1", "a--2.local"),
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
            ("kvm", "kvm-1.local"),
            ("kvm", "kvm-02.local"),
            ("kvm", "kvm-+2.local"),
            ("kvm", "kvm-99999999999.local"),
            ("kvm", "kv-2.local"),
            ("kvm", "kvm.example.org"),
            ("kvm-3", "kvm-2.local"),
            ("kvm-3", "kvm.local"),
            ("kvm-1", "kvm-1-2.local"),
            ("kvm-1", "desk-2.local"),
            ("kvm-01", "kvm-2.local"),
        ] {
            assert!(!is(chosen, used), "{chosen} {used}");
        }

        // 63 letters in all, whatever is cut for that.
        let a = |n| "a".repeat(n);
        for (chosen, used) in [
            (a(63), a(61) + "-2"),
            (a(62), a(61) + "-2"),
            (a(61), a(61) + "-2"),
            (a(60), a(60) + "-2"),
            (a(63), a(60) + "-10"),
            (a(61) + "-9", a(60) + "-10"),
            (a(60) + "-10", a(60) + "-11"),
        ] {
            assert!(used.len() <= LENGTH);
            assert!(is(&chosen, &format!("{used}.local")), "{chosen} {used}");
        }
        for (chosen, used) in [
            (a(63), a(60) + "-2"),
            (a(63), a(61) + "-10"),
            (a(60), a(59) + "-2"),
            (a(61) + "-9", a(61) + "-8"),
        ] {
            assert!(!is(&chosen, &format!("{used}.local")), "{chosen} {used}");
        }
    }
}
