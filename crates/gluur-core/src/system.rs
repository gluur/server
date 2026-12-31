//! What the system around the server does for it: SSH, its keys, the password of `root` for that, the clock, the name of the device,
//! the memory card of a device that starts from other storage, and the reset to a new device.
//!
//! The web role can ask for exactly thirteen things, see [`Change`]. The starting process checks them, writes them down for the system and says
//! what is there now, see [`State`].

use crate::card;
use crate::clock;
use crate::hostname::{Hostname, Naming};
use crate::ssh::{self, Key};
use crate::usb_drive;

/// How often the hash of the password of `root` is repeated, at least and at most. More would only keep the device busy at each login.
pub const ROUNDS_MIN: u32 = 100_000;
pub const ROUNDS_MAX: u32 = 999_999;

/// Stands for "no USB drive" between the processes.
const NO_DRIVE: u8 = u8::MAX;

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
    /// These keys are for SSH too.
    Add(Vec<Key>),
    /// This key is no longer for SSH.
    Remove(Key),
    /// Who sets the clock.
    Clock(clock::Settings),
    /// The time of the browser of an administrator, in seconds since 1970. The system takes it only when no time server set the clock.
    Now(u64),
    /// After so many minutes an unused USB drive closes.
    DriveMinutes(u8),
    /// The device restarts, and the card is a USB drive.
    DriveOpen,
    /// What happens with the memory card.
    Card(card::Wish),
    /// How the device is called. `None`: as the system wants.
    Name(Option<Hostname>),
    /// Everything that somebody has set is erased, and the device restarts. See notes/reset.md.
    Reset {
        images: bool,
    },
}

/// What is there, for the web role.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct State {
    /// How many changes of this web role are done, so that it knows its answer. It begins again after 255.
    pub done: u8,
    pub ssh: bool,
    /// The keys that somebody gave the device.
    pub keys: Vec<Key>,
    /// The file with them has something wrong in it, so none of them counts.
    pub damaged: bool,
    /// The image has a key of its own, which nobody can remove here.
    pub built_in: bool,
    /// Which password `root` has. `None`: it is locked.
    pub root: Option<Mark>,
    /// The system did what it was told last.
    pub works: bool,
    /// Who sets the clock, and how that goes. `None`: the system does not say it, so perhaps it does not know these settings.
    pub clock: clock::Settings,
    pub time: Option<clock::Status>,
    /// `None`: this device has no memory card beside its storage.
    pub card: Option<card::Status>,
    pub naming: Naming,
    /// The USB drive: after so many minutes an unused one closes. `None`: this device cannot open the card as one.
    pub drive: Option<u8>,
    /// The system can erase all settings.
    pub can_reset: bool,
    /// It was asked for that, and restarts in a moment.
    pub resets: bool,
    /// The last time some old files on the card could not be erased. The system does not use them.
    pub unfinished: bool,
}

impl State {
    /// Somebody can log in with a key.
    pub fn has_key(&self) -> bool {
        self.built_in || !self.keys.is_empty()
    }

    pub(crate) fn encode(&self) -> Vec<u8> {
        let flags = [
            self.ssh,
            self.damaged,
            self.works,
            self.built_in,
            self.root.is_some(),
            self.clock.dhcp,
            self.can_reset,
            self.resets,
        ];
        let flags = flags.iter().rev().fold(0, |all, f| all << 1 | u8::from(*f));
        let mut data = vec![self.done, flags];
        data.extend(self.root.iter().flat_map(Mark::bytes));
        let time = self.time.as_ref().map(clock::Status::text);
        let card = self.card.as_ref().map(card::Status::text);
        let own = [
            self.clock.text(),
            time.unwrap_or_default(),
            card.unwrap_or_default(),
        ];
        let texts = own.iter().map(String::as_str);
        for text in texts.chain(self.naming.texts()) {
            data.extend((text.len() as u16).to_le_bytes());
            data.extend(text.as_bytes());
        }
        data.push(self.drive.unwrap_or(NO_DRIVE));
        data.push(self.unfinished.into());
        data.extend(ssh::lines(&self.keys).as_bytes());
        data
    }

    pub(crate) fn decode(data: &[u8]) -> Option<Self> {
        let [done, flags, rest @ ..] = data else {
            return None;
        };
        let (root, rest) = if flags & 16 != 0 {
            let (mark, rest) = rest.split_at_checked(SALT)?;
            (Some(Mark::new(mark)?), rest)
        } else {
            (None, rest)
        };
        let text = |from: &mut &[u8]| {
            let (size, rest) = from.split_first_chunk()?;
            let (text, rest) = rest.split_at_checked(u16::from_le_bytes(*size).into())?;
            *from = rest;
            String::from_utf8(text.to_vec()).ok()
        };
        let mut rest = rest;
        let mut clock = clock::Settings::read(&text(&mut rest)?)?;
        clock.dhcp = flags & 32 != 0;
        let time = match &text(&mut rest)?[..] {
            "" => None,
            t => Some(clock::Status::read(t)?),
        };
        let card = match &text(&mut rest)?[..] {
            "" => None,
            t => Some(card::Status::read(t)?),
        };
        let names = [text(&mut rest)?, text(&mut rest)?, text(&mut rest)?];
        let naming = Naming::from_texts(names)?;
        let ([drive, unfinished @ 0..=1], rest) = rest.split_first_chunk()? else {
            return None;
        };
        let drive = match *drive {
            NO_DRIVE => None,
            m => Some(usb_drive::MINUTES.into_iter().find(|c| *c == m)?),
        };
        let keys = ssh::read_stored(std::str::from_utf8(rest).ok()?).ok()?;
        Some(State {
            done: *done,
            ssh: flags & 1 != 0,
            keys,
            damaged: flags & 2 != 0,
            works: flags & 4 != 0,
            built_in: flags & 8 != 0,
            root,
            clock,
            time,
            card,
            naming,
            drive,
            can_reset: flags & 64 != 0,
            resets: flags & 128 != 0,
            unfinished: *unfinished == 1,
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
