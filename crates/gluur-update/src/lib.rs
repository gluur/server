//! Signed updates of the Gluur server, with a way back.
//!
//! [`package`] is the file that the owner downloads, and what must be true before anything of it is used. [`versions`] is the folder with
//! the installed versions, and which of them runs. [`link`] connects a running version with the process that started it.

pub mod link;
pub mod package;
pub mod versions;

use std::fmt;
use std::str::FromStr;

/// Three numbers. Nothing else, so that it is always clear which one is newer, and so that it is safe as the name of a folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version([u16; 3]);

impl FromStr for Version {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, ()> {
        let mut out = [0; 3];
        let mut parts = s.split('.');
        for n in &mut out {
            *n = parts.next().and_then(|p| p.parse().ok()).ok_or(())?;
        }
        let v = Version(out);
        // One spelling only: no `+1` and no `01`.
        (parts.next().is_none() && v.to_string() == s)
            .then_some(v)
            .ok_or(())
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c] = self.0;
        write!(f, "{a}.{b}.{c}")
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

/// The version of this program.
pub fn this() -> Version {
    let v = env!("CARGO_PKG_VERSION").parse();
    v.expect("our own version has three numbers")
}

#[cfg(test)]
mod tests {
    use super::*;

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
            "1.2.3-rc",
            "1.2.65536",
            "../..",
            " 1.2.3",
        ] {
            assert_eq!(v(bad), Err(()), "{bad}");
        }
        this();
    }
}
