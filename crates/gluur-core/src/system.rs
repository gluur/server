//! What the system around the server does for it: SSH, and the password of `root` for that.
//!
//! The web role can ask for exactly four things, see [`Change`]. The starting process checks them, writes them down for the system and says
//! what is there now, see [`State`].

/// How often the hash of the password of `root` is repeated, at least and at most. More would only keep the device busy at each login.
pub const ROUNDS_MIN: u32 = 100_000;
pub const ROUNDS_MAX: u32 = 999_999;

const START: &str = "$6$rounds=";
const SALT: usize = 16;
const SUM: usize = 86;

fn is_letter(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'.' || b == b'/'
}

/// A password of `root` as the system keeps it: SHA-512-crypt, `$6$rounds=N$SALT$HASH`, and nothing else. It never shows in a log.
#[derive(Clone, PartialEq, Eq)]
pub struct RootHash(String);

impl RootHash {
    /// So long is every one of them.
    pub const LENGTH: usize = START.len() + 6 + 1 + SALT + 1 + SUM;

    /// `None` if it is not exactly this form.
    pub fn read(text: &str) -> Option<Self> {
        let (rounds, rest) = text.strip_prefix(START)?.split_once('$')?;
        let (salt, sum) = rest.split_once('$')?;
        let letters = |s: &str, count| s.len() == count && s.bytes().all(is_letter);
        let digits = rounds.len() == 6 && rounds.bytes().all(|b| b.is_ascii_digit());
        let good = digits
            && (ROUNDS_MIN..=ROUNDS_MAX).contains(&rounds.parse().ok()?)
            && letters(salt, SALT)
            && letters(sum, SUM);
        good.then(|| RootHash(text.to_owned()))
    }

    pub fn text(&self) -> &str {
        &self.0
    }

    pub fn mark(&self) -> Mark {
        let salt = &self.0.as_bytes()[START.len() + 7..][..SALT];
        Mark(salt.try_into().expect("checked in `read`"))
    }
}

impl std::fmt::Debug for RootHash {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RootHash")
    }
}

/// Tells one hash from another without showing it: its salt, which is random for each one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mark([u8; SALT]);

impl Mark {
    pub fn new(salt: &[u8]) -> Option<Self> {
        let salt: [u8; SALT] = salt.try_into().ok()?;
        salt.iter().all(|b| is_letter(*b)).then_some(Mark(salt))
    }

    pub fn bytes(&self) -> &[u8] {
        &self.0
    }
}

impl std::fmt::Display for Mark {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(std::str::from_utf8(&self.0).unwrap_or_default())
    }
}

/// All that the web role can change in the system.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    SshOn,
    SshOff,
    /// `root` gets the password with this hash.
    Root(RootHash),
    /// `root` has no password, so nobody can log in with one.
    Locked,
}

/// What is there, for the web role.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct State {
    /// How many changes of this web role are done, so that it knows its answer. It begins again after 255.
    pub done: u8,
    pub ssh: bool,
    /// There is a key for SSH.
    pub keys: bool,
    /// Which password `root` has. `None`: it is locked.
    pub root: Option<Mark>,
    /// The system did what it was told last.
    pub works: bool,
}

impl State {
    pub(crate) fn encode(&self) -> Vec<u8> {
        let flags = [self.ssh, self.keys, self.works];
        let flags = flags.iter().rev().fold(0, |all, f| all << 1 | u8::from(*f));
        let mut data = vec![self.done, flags];
        data.extend(self.root.iter().flat_map(Mark::bytes));
        data
    }

    pub(crate) fn decode(data: &[u8]) -> Option<Self> {
        let [done, flags @ 0..8, mark @ ..] = data else {
            return None;
        };
        let root = if mark.is_empty() {
            None
        } else {
            Some(Mark::new(mark)?)
        };
        Some(State {
            done: *done,
            ssh: flags & 1 != 0,
            keys: flags & 2 != 0,
            works: flags & 4 != 0,
            root,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_this_form_of_hash_counts() {
        let sum = "a./9".repeat(22)[..86].to_owned();
        let good = format!("$6$rounds=100000$0123456789abcde/${sum}");
        let hash = RootHash::read(&good).unwrap();
        assert_eq!((hash.text(), good.len()), (&good[..], RootHash::LENGTH));
        assert_eq!(hash.mark().to_string(), "0123456789abcde/");
        assert!(!format!("{hash:?}").contains("a./9"));
        assert!(RootHash::read(&good.replace("100000", "999999")).is_some());
        for bad in [
            "",
            "!",
            "*",
            &good[1..],
            &good[..good.len() - 1],
            &format!("{good}a"),
            &format!("{good}\n"),
            &format!("{good}:0:"),
            &good.replace("$6$", "$5$"),
            &good.replace("rounds=100000$", ""),
            &good.replace("100000", "099999"),
            &good.replace("100000", "99999"),
            &good.replace("100000", "+99999"),
            &good.replace("100000", "1000000"),
            &good.replace("abcde/", "abcde"),
            &good.replace("abcde/", "abcde:"),
            &good.replace("abcde/", "abcd\u{e9}"),
            &good.replace("9a", "9:"),
        ] {
            assert!(RootHash::read(bad).is_none(), "{bad}");
        }
    }
}
