//! What a user may do.

use serde::{Deserialize, Serialize};

/// A set of permissions. In files and messages it is a list of names, and an unknown name is an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(try_from = "Vec<String>", into = "Vec<&'static str>")]
pub struct Rights(u16);

impl Rights {
    pub const NONE: Rights = Rights(0);
    /// See the screen.
    pub const WATCH: Rights = Rights(1);
    /// Keyboard and mouse.
    pub const INPUT: Rights = Rights(1 << 1);
    /// The power and the reset button.
    pub const POWER: Rights = Rights(1 << 2);
    /// Put images into the virtual drive and eject them.
    pub const DRIVE: Rights = Rights(1 << 3);
    /// Upload and delete images.
    pub const IMAGES: Rights = Rights(1 << 4);
    /// Network, clock, the screen on the device and the choice of the video. Not the certificate, see `http.rs`.
    pub const SETTINGS: Rights = Rights(1 << 5);
    pub const UPDATES: Rights = Rights(1 << 6);
    /// Add, change and delete users.
    pub const USERS: Rights = Rights(1 << 7);

    /// An administrator is somebody who has all of them.
    pub const ALL: Rights = Rights((1 << 8) - 1);
    /// Each of these is something that only the page with control can do.
    pub const CONTROL: Rights =
        Rights(Self::INPUT.0 | Self::POWER.0 | Self::DRIVE.0 | Self::SETTINGS.0);
    /// Useless without the screen.
    const SEEING: Rights = Rights(Self::INPUT.0 | Self::POWER.0 | Self::DRIVE.0);

    pub const NAMES: [(Rights, &'static str); 8] = [
        (Self::WATCH, "watch"),
        (Self::INPUT, "input"),
        (Self::POWER, "power"),
        (Self::DRIVE, "drive"),
        (Self::IMAGES, "images"),
        (Self::SETTINGS, "settings"),
        (Self::UPDATES, "updates"),
        (Self::USERS, "users"),
    ];

    /// Those of both.
    pub fn only(self, these: Rights) -> Rights {
        Rights(self.0 & these.0)
    }

    /// All of these.
    pub fn has(self, these: Rights) -> bool {
        self.0 & these.0 == these.0
    }

    /// At least one of these.
    pub fn any(self, these: Rights) -> bool {
        self.0 & these.0 != 0
    }

    pub const fn and(self, these: Rights) -> Rights {
        Rights(self.0 | these.0)
    }

    pub fn without(self, these: Rights) -> Rights {
        Rights(self.0 & !these.0)
    }

    /// Whoever uses the computer also sees it.
    pub fn complete(self) -> Rights {
        if self.any(Self::SEEING) {
            self.and(Self::WATCH)
        } else {
            self
        }
    }

    pub fn names(self) -> Vec<&'static str> {
        let mine = Self::NAMES.iter().filter(|(r, _)| self.has(*r));
        mine.map(|(_, name)| *name).collect()
    }
}

impl From<Rights> for Vec<&'static str> {
    fn from(r: Rights) -> Self {
        r.names()
    }
}

impl TryFrom<Vec<String>> for Rights {
    type Error = &'static str;

    fn try_from(names: Vec<String>) -> Result<Self, Self::Error> {
        names.iter().try_fold(Self::NONE, |all, name| {
            let known = Self::NAMES.iter().find(|(_, n)| n == name);
            known.map(|(r, _)| all.and(*r)).ok_or("unknown permission")
        })
    }
}

/// What a request or a message needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    /// Not even a login.
    Nothing,
    /// Any user, for example to change the own password.
    Login,
    All(Rights),
    Any(Rights),
}

impl Need {
    /// Whether a user with these rights may do it.
    pub fn allows(self, rights: Rights) -> bool {
        match self {
            Need::Nothing | Need::Login => true,
            Need::All(these) => rights.has(these),
            Need::Any(these) => rights.any(these),
        }
    }

    /// Whether it exists on a board that offers these permissions. An administrator is one on each board.
    pub fn exists(self, offered: Rights) -> bool {
        match self {
            Need::All(Rights::ALL) => true,
            need => need.allows(offered),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_sets() {
        for (r, name) in Rights::NAMES {
            assert_eq!(Rights::try_from(vec![name.to_owned()]), Ok(r));
            assert!(Rights::ALL.has(r));
            assert_eq!(
                r.complete().has(Rights::WATCH),
                ["watch", "input", "power", "drive"].contains(&name)
            );
        }
        let all: Vec<String> = Rights::ALL.names().iter().map(|n| n.to_string()).collect();
        assert_eq!(all.len(), Rights::NAMES.len());
        assert_eq!(Rights::try_from(all), Ok(Rights::ALL));
        for bad in ["", "Watch", "all"] {
            assert!(Rights::try_from(vec!["watch".to_owned(), bad.to_owned()]).is_err());
        }
        assert!(Rights::ALL.has(Rights::NONE) && !Rights::ALL.any(Rights::NONE));
        assert!(!Rights::WATCH.any(Rights::CONTROL));
        let less = Rights::ALL.without(Rights::POWER);
        assert!(!Need::All(Rights::POWER).exists(less) && Need::Any(Rights::CONTROL).exists(less));
        assert!(Need::All(Rights::ALL).exists(less) && Need::Login.exists(less));
    }
}
