//! What `gluur import-config` needs to know about the files of this role. It runs as root, before the server.

use base64::Engine;
use base64::prelude::BASE64_STANDARD_NO_PAD as BASE64;

use gluur_core::screen::Dark;
use gluur_core::system::RootHash;

use crate::auth::{AuthFile, Cost, PASSWORD_MAX, PASSWORD_MIN, Root, Stored, User};
use crate::cert;
use crate::files::{hex, random, unhex};
use crate::rights::Rights;
use crate::system::{fits_root, root_hash};

/// Names in the folder of this role.
pub const AUTH: &str = "auth.toml";
pub const CERTIFICATE: &str = cert::GIVEN;
/// Here because the settings on the card did not work. Without a user, nobody may do the setup then: the owner probably wanted `[admin]`.
pub const CLOSED: &str = "setup-closed";

/// When the tiny screen on the device turns off.
pub const SCREEN: &str = "screen";

/// Whether the touch screen on the device may press the buttons of the attached computer.
pub const SCREEN_KEYS: &str = "screen-power";

/// How far the picture on that screen is turned, in degrees clockwise.
pub const SCREEN_TURN: &str = "screen-turn";

/// Whether that screen may show what the attached computer shows: `on`, or anything else.
pub const SCREEN_LIVE: &str = "screen-live";

/// The page on that screen that comes first.
pub const SCREEN_MAIN: &str = "screen-main";

/// What is in that file.
pub fn keys_text(on: bool) -> &'static str {
    if on { "on\n" } else { "off\n" }
}

/// What is in the other one.
pub fn dark_text(dark: Dark) -> String {
    format!("{}\n", dark.minutes())
}

/// Why the setup is closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Closed {
    /// The file has a mistake, or could not be stored.
    Mistake,
    /// The file has another name, such as gluur.toml.txt.
    Name,
    /// The partition with the file cannot be read.
    Unreadable,
    /// Not from the import: the users cannot be read, or the storage for them is missing.
    Lost,
}

impl Closed {
    pub fn word(self) -> &'static str {
        match self {
            Closed::Mistake => "mistake",
            Closed::Name => "name",
            Closed::Unreadable => "unreadable",
            Closed::Lost => "lost",
        }
    }

    /// What is in this folder. Whatever is wrong with the mark itself, it counts.
    pub fn load(state: &std::path::Path) -> Option<Self> {
        let path = state.join(CLOSED);
        match std::fs::symlink_metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            _ => {
                let data = std::fs::read(&path).unwrap_or_default();
                let known = [Closed::Name, Closed::Unreadable];
                let found = known.into_iter().find(|c| c.word().as_bytes() == data);
                Some(found.unwrap_or(Closed::Mistake))
            }
        }
    }
}

/// How a password hash begins that we take. Others would take another time to check, and that would tell who exists.
fn start() -> String {
    let c = Cost::default();
    format!("$argon2id$v=19$m={},t={},p=1$", c.memory_kib, c.passes)
}

/// A password, or a hash of it, that somebody gave for an administrator.
pub struct Password {
    stored: Stored,
    /// Not known when only the hash was given.
    text: Option<String>,
}

impl Password {
    /// `None` if it is too short or too long.
    pub fn new(text: &str) -> Option<Self> {
        let good = text.chars().count() >= PASSWORD_MIN && text.len() <= PASSWORD_MAX;
        let stored = good.then(|| Stored::new(text, Cost::default())).flatten()?;
        let text = Some(text.to_owned()).filter(|t| fits_root(t));
        Some(Password { stored, text })
    }

    /// Whether `root` can have it too.
    pub fn is_for_root(&self) -> bool {
        self.text.is_some()
    }

    /// From the usual form, `$argon2id$v=19$m=...,t=...,p=1$salt$hash`.
    pub fn from_hash(text: &str) -> Option<Self> {
        let (salt, hash) = text.strip_prefix(&start())?.split_once('$')?;
        let salt: [u8; 16] = BASE64.decode(salt).ok()?.try_into().ok()?;
        let hash: [u8; 32] = BASE64.decode(hash).ok()?.try_into().ok()?;
        let stored = Stored {
            cost: Cost::default(),
            salt: hex(&salt),
            hash: hex(&hash),
        };
        Some(Password { stored, text: None })
    }

    pub fn hash(&self) -> String {
        let salt = unhex::<16>(&self.stored.salt).unwrap_or_default();
        let hash = unhex::<32>(&self.stored.hash).unwrap_or_default();
        format!("{}{}${}", start(), BASE64.encode(salt), BASE64.encode(hash))
    }
}

/// What came of [`administrator`].
pub struct Administrator {
    /// The new file.
    pub text: String,
    /// The old one was damaged, so this user is the only one.
    pub damaged: bool,
    /// The password for `root`. `None`: it has to be locked, or that was not asked for.
    pub root: Option<RootHash>,
}

/// Makes this user an enabled administrator with this password without passkeys, login codes and tokens, and leaves the others alone. `before` is the file as it is
/// now. `None`: the name cannot be used. `root`: this user becomes the first administrator, whose password `root` has. The owner has the device in
/// hand, so that is no surprise.
pub fn administrator(
    before: Option<&str>,
    name: &str,
    password: Password,
    root: bool,
) -> Option<Administrator> {
    let read = before.and_then(AuthFile::read);
    let damaged = before.is_some() && read.is_none();
    let mut file = read.map(|(f, _)| f).unwrap_or_default();
    let found = file.typed_exactly(name);
    let name = file.name(name, found.as_deref()).ok()?;
    let id = found.clone().unwrap_or_else(|| hex(&random::<8>()));
    let hash = password.text.as_deref().filter(|_| root);
    let hash = hash.and_then(root_hash);
    if root {
        file.root = Some(Root {
            user: id.clone(),
            mark: None,
        });
    }
    file.new_password(&id, hash.as_ref());
    let user = User {
        id,
        name,
        rights: Rights::ALL,
        enabled: true,
        password: password.stored,
        passkeys: Vec::new(),
        codes: None,
        tokens: Vec::new(),
    };
    match file
        .users
        .iter_mut()
        .find(|u| Some(&u.id) == found.as_ref())
    {
        Some(u) => *u = user,
        None => file.users.push(user),
    }
    Some(Administrator {
        text: file.write()?,
        damaged,
        root: hash,
    })
}

/// The file with a certificate and its key, if they work together. Both are PEM.
pub fn certificate(chain: &str, key: &str) -> Option<String> {
    let text = format!("{}\n{}\n", key.trim(), chain.trim());
    (text.len() <= cert::SIZE && cert::settings(&text).is_ok()).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn login(text: &str, name: &str, password: &str) -> bool {
        let (file, _) = AuthFile::read(text).unwrap();
        let user = file.typed(name).unwrap();
        user.enabled && user.rights == Rights::ALL && user.password.matches(password)
    }

    #[test]
    fn an_administrator_is_made_or_gets_a_new_password() {
        let new = |p: &str| Password::new(p).unwrap();
        let administrator = |before, name: &str, p| {
            let made = administrator(before, name, p, false)?;
            assert!(made.root.is_none());
            Some((made.text, made.damaged))
        };
        let (one, damaged) = administrator(None, " Anna ", new("first password")).unwrap();
        assert!(!damaged && login(&one, "anna", "first password"));
        let (two, _) = administrator(Some(&one), "Ben", new("other password")).unwrap();
        assert!(login(&two, "Anna", "first password") && login(&two, "ben", "other password"));

        // Disabled and with fewer rights: that is the way back.
        let (mut file, _) = AuthFile::read(&two).unwrap();
        let id = file.users[0].id.clone();
        (file.users[0].enabled, file.users[0].rights) = (false, Rights::WATCH);
        let less = file.write().unwrap();
        let (back, _) = administrator(Some(&less), "ANNA", new("third password")).unwrap();
        assert!(login(&back, "Anna", "third password"));
        let (file, _) = AuthFile::read(&back).unwrap();
        assert_eq!((file.users.len(), &file.users[0].id), (2, &id));
        assert!(file.users[0].codes.is_none());

        let (fresh, damaged) = administrator(Some("x"), "Anna", new("a password")).unwrap();
        assert!(damaged && login(&fresh, "Anna", "a password"));
        assert!(administrator(None, "a\nb", new("a password")).is_none());
        assert!(Password::new("too short").is_none());
    }

    #[test]
    fn a_hash_goes_there_and_back() {
        let p = Password::new("a good password").unwrap();
        let hash = p.hash();
        assert!(hash.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"));
        let same = Password::from_hash(&hash).unwrap();
        assert!(same.stored.matches("a good password") && !same.stored.matches("another one"));
        for bad in [
            "",
            "a good password",
            &hash[..hash.len() - 1],
            &hash.replace("t=2", "t=9"),
            &hash.replace("argon2id", "argon2i"),
            &format!("{hash}$"),
        ] {
            assert!(Password::from_hash(bad).is_none(), "{bad}");
        }
    }
}
