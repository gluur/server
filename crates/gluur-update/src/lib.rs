//! Signed updates of the Gluur server, with a way back.
//!
//! [`package`] is the file that the owner downloads, and what must be true before anything of it is used. [`versions`] is the folder with
//! the installed versions, and which of them runs. [`systems`] does the same for the whole system, where the card has two of them. [`link`] connects a running version with the process that started it.

pub mod link;
pub mod package;
pub mod releases;
pub mod systems;
pub mod versions;

use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;

/// The most letters of a version.
const LONGEST: usize = 48;

/// A version as in SemVer 2.0, such as 0.1.0, 0.1.0-dev.2 or 0.1.0-dev.2+3.g1a2b3c4. It has one spelling only and is safe as the name of a folder.
///
/// The order is the one of SemVer, except that what is behind the `+` counts last instead of never. So two versions are equal only if they
/// are the same.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Version {
    text: [u8; LONGEST],
    length: usize,
}

impl Version {
    fn text(&self) -> &str {
        std::str::from_utf8(&self.text[..self.length]).unwrap_or_default()
    }

    /// The three numbers, what is behind the `-`, and what is behind the `+`.
    fn parts(&self) -> (&str, Option<&str>, Option<&str>) {
        split(self.text())
    }

    /// Whether it is from exactly the commit of a tag. Only such ones are given to others.
    pub fn is_tagged(&self) -> bool {
        self.parts().2.is_none()
    }

    /// Whether it comes before a finished one, like 0.1.0-dev.2.
    pub fn is_early(&self) -> bool {
        self.parts().1.is_some()
    }
}

fn split(s: &str) -> (&str, Option<&str>, Option<&str>) {
    let (s, build) = s.split_once('+').map_or((s, None), |(s, b)| (s, Some(b)));
    let (s, before) = s.split_once('-').map_or((s, None), |(s, b)| (s, Some(b)));
    (s, before, build)
}

fn is_number(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// Numbers by their value and before words, and the shorter list first.
fn order(a: &str, b: &str) -> Ordering {
    let part = |a: &str, b: &str| match (is_number(a), is_number(b)) {
        // Longer numbers are larger, because they do not begin with 0.
        (true, true) => a.len().cmp(&b.len()).then(a.cmp(b)),
        (a_is, b_is) => b_is.cmp(&a_is).then(a.cmp(b)),
    };
    let (mut a, mut b) = (a.split('.'), b.split('.'));
    loop {
        return match (a.next(), b.next()) {
            (Some(a), Some(b)) => match part(a, b) {
                Ordering::Equal => continue,
                o => o,
            },
            (a, b) => a.is_some().cmp(&b.is_some()),
        };
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        let ((n, before, build), (m, other_before, other_build)) = (self.parts(), other.parts());
        order(n, m)
            .then_with(|| match (before, other_before) {
                (Some(a), Some(b)) => order(a, b),
                // 0.1.0-dev.2 is before 0.1.0.
                (a, b) => b.is_some().cmp(&a.is_some()),
            })
            .then_with(|| match (build, other_build) {
                (Some(a), Some(b)) => order(a, b),
                (a, b) => a.is_some().cmp(&b.is_some()),
            })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl FromStr for Version {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, ()> {
        let (numbers, before, build) = split(s);
        let plain = |n: &str| is_number(n) && (n == "0" || !n.starts_with('0'));
        let word =
            |w: &str| !w.is_empty() && w.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
        let good = numbers.split('.').count() == 3
            && numbers.split('.').all(plain)
            && before.is_none_or(|b| b.split('.').all(|w| word(w) && (!is_number(w) || plain(w))))
            && build.is_none_or(|b| b.split('.').all(|w| word(w) && (!is_number(w) || plain(w))));
        let mut text = [0; LONGEST];
        let place = text.get_mut(..s.len()).filter(|_| good).ok_or(())?;
        place.copy_from_slice(s.as_bytes());
        Ok(Version {
            text,
            length: s.len(),
        })
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.text())
    }
}

impl fmt::Debug for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.text())
    }
}

impl serde::Serialize for Version {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> serde::Deserialize<'de> for Version {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        s.parse()
            .map_err(|()| serde::de::Error::custom("not a version"))
    }
}

/// The version of this program, from the Git tags, see `build.rs`.
pub fn this() -> Version {
    const { assert!(env!("GLUUR_VERSION").len() <= LONGEST) };
    let v = env!("GLUUR_VERSION").parse();
    v.expect("the tag in Git must be a version as in SemVer")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::cell::Cell;
    use std::io;

    thread_local! {
        /// How many more times something can be stored before the power goes.
        static POWER: Cell<Option<u32>> = const { Cell::new(None) };
    }

    pub fn cut_power_after(steps: Option<u32>) {
        POWER.set(steps);
    }

    /// Called before each step that stores something.
    pub fn power() -> io::Result<()> {
        match POWER.get() {
            Some(0) => Err(io::Error::other("no power")),
            n => {
                POWER.set(n.map(|n| n - 1));
                Ok(())
            }
        }
    }

    #[test]
    fn versions_have_one_spelling_and_an_order() {
        let v = |s: &str| s.parse::<Version>();
        assert!(v("0.10.0") > v("0.9.9") && v("1.0.0") > v("0.65535.0"));
        assert_eq!(v("1.2.3").unwrap().to_string(), "1.2.3");
        for bad in [
            "",
            "1",
            "1.2",
            "1.2.3.4",
            "1.2.x",
            "01.2.3",
            "+1.2.3",
            "1.2.3-",
            "1.2.3+",
            "1.2.3-a..b",
            "1.2.3-dev.01",
            "1.2.3-dev_1",
            "1.2.3-dev/1",
            "1.2.3+a+b",
            "1.2-dev.3",
            "v1.2.3",
            "-1.2.3",
            "1.2.3-\u{e9}",
            "1.2.3-0123456789012345678901234567890123456789x-toolong",
            "../..",
            " 1.2.3",
        ] {
            assert_eq!(v(bad), Err(()), "{bad}");
        }
        // As in chapter 11 of SemVer, and what we have.
        let rising = [
            "0.0.9",
            "0.1.0-dev",
            "0.1.0-dev.1",
            "0.1.0-dev.1+1.gfffffff",
            "0.1.0-dev.1+2.g0000000",
            "0.1.0-dev.1+10.gd4c5390",
            "0.1.0-dev.2",
            "0.1.0-dev.10",
            "0.1.0-rc.1",
            "0.1.0",
            "0.1.0+3.g1a2b3c4",
            "0.1.1-dev.1",
            "0.2.0",
            "0.10.0",
            "1.0.0-alpha",
            "1.0.0-alpha.1",
            "1.0.0-alpha.beta",
            "1.0.0-beta",
            "1.0.0-beta.2",
            "1.0.0-beta.11",
            "1.0.0-rc.1",
            "1.0.0",
            "99999999999999999999.0.0",
        ];
        for (i, a) in rising.iter().enumerate() {
            for (j, b) in rising.iter().enumerate() {
                assert_eq!(v(a).unwrap().cmp(&v(b).unwrap()), i.cmp(&j), "{a} {b}");
            }
            assert_eq!(v(a).unwrap().is_tagged(), !a.contains('+'));
        }
        this();
    }
}
