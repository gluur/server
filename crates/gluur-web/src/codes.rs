//! Login codes from an authenticator app, RFC 6238, and recovery codes for when the app or the clock is not there.

use ring::hmac;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::auth::letters;
use crate::files::{hex, random, unhex};

/// The seconds for which the app shows one code.
const STEP: u64 = 30;
/// So many steps before and after this one also count: the clocks differ, and typing takes time.
const NEAR: u64 = 1;
/// So many used codes are known. More than count at the same time, so that a clock that jumps does not make them good again.
const USED: usize = 8;
const RECOVERY: usize = 10;
/// About 79 bits, so that nobody finds one, also not with the file. That is why a fast hash is enough.
const RECOVERY_LEN: usize = 16;
/// The first of December 2026. A clock from before that is wrong.
pub const BEFORE_US: u64 = 1_796_083_200;

/// What the file has about the codes of a user.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Codes {
    /// The app needs the same one, so it cannot be a hash.
    secret: String,
    /// The steps of the last codes that were used.
    #[serde(default)]
    used: Vec<u64>,
    /// SHA-256 of the recovery codes that are left.
    recovery: Vec<String>,
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Checked {
    /// A code from the app.
    Right,
    /// A recovery code, which is used up now.
    Recovery,
    Wrong,
    /// The clock of the device is certainly wrong, so no code from the app can be right.
    Clock,
}

/// Whether it looks like a code from the app. Everything else is a recovery code.
pub fn from_app(typed: &str) -> bool {
    typed.len() == 6 && typed.bytes().all(|b| b.is_ascii_digit())
}

/// RFC 4226, 5.3, with six digits.
fn code(secret: &[u8], step: u64) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, secret);
    let sum = hmac::sign(&key, &step.to_be_bytes());
    let sum = sum.as_ref();
    let at = usize::from(sum[19] & 15);
    let number = u32::from_be_bytes([sum[at] & 0x7f, sum[at + 1], sum[at + 2], sum[at + 3]]);
    format!("{:06}", number % 1_000_000)
}

fn recovery_hash(code: &str) -> String {
    hex(&Sha256::digest(format!("gluur recovery code {code}")))
}

/// A new secret, which the app must show it knows before it counts.
#[derive(Clone, Copy)]
pub struct Secret([u8; 20]);

impl Secret {
    pub fn new() -> Self {
        Secret(random())
    }

    /// As apps want it, RFC 4648, 6.
    pub fn text(&self) -> String {
        const LETTERS: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
        let groups = self.0.as_chunks::<5>().0.iter().flat_map(|c| {
            let n = c.iter().fold(0, |n, b| n << 8 | u64::from(*b));
            (0..8)
                .rev()
                .map(move |i| char::from(LETTERS[(n >> (5 * i) & 31) as usize]))
        });
        groups.collect()
    }

    /// What the app reads from the picture.
    pub fn link(&self, user: &str, device: &str) -> String {
        let safe = |s: &str| {
            let one = |b: u8| match b {
                b if b.is_ascii_alphanumeric() || b"-._".contains(&b) => char::from(b).to_string(),
                b => format!("%{b:02X}"),
            };
            s.bytes().map(one).collect::<String>()
        };
        let (user, device) = (safe(user), safe(device));
        let secret = self.text();
        format!("otpauth://totp/Gluur:{user}%20-%20{device}?secret={secret}&issuer=Gluur")
    }

    /// The codes for a user, if this is what the app shows now. Also returns the recovery codes, which nobody can see again.
    pub fn accept(&self, typed: &str, now: u64) -> Result<(Codes, Vec<String>), Checked> {
        let mut codes = Codes {
            secret: hex(&self.0),
            used: Vec::new(),
            recovery: Vec::new(),
        };
        match codes.check(typed, now) {
            Checked::Right => {
                let recovery = codes.renew();
                Ok((codes, recovery))
            }
            other => Err(other),
        }
    }
}

impl Codes {
    /// New recovery codes. The old ones no longer count.
    pub fn renew(&mut self) -> Vec<String> {
        let new: Vec<String> = (0..RECOVERY).map(|_| letters(RECOVERY_LEN)).collect();
        self.recovery = new.iter().map(|c| recovery_hash(c)).collect();
        let parts = |c: &String| format!("{}-{}-{}-{}", &c[..4], &c[4..8], &c[8..12], &c[12..]);
        new.iter().map(parts).collect()
    }

    /// The recovery codes that are left.
    pub fn left(&self) -> usize {
        self.recovery.len()
    }

    /// Checks a code, as [`crate::auth::tidy`] returns it, and uses it up.
    pub fn check(&mut self, typed: &str, now: u64) -> Checked {
        if !from_app(typed) {
            let hash = recovery_hash(typed);
            let mut found = None;
            for (i, r) in self.recovery.iter().enumerate() {
                if r.as_bytes().ct_eq(hash.as_bytes()).into() {
                    found = Some(i);
                }
            }
            return match found {
                Some(i) => {
                    self.recovery.remove(i);
                    Checked::Recovery
                }
                None => Checked::Wrong,
            };
        }
        let Some(secret) = unhex::<20>(&self.secret) else {
            return Checked::Wrong;
        };
        let step = now / STEP;
        let last = self.used.iter().copied().max();
        // Either the clock was wrong when that code was used, or it is now. If it is right again, the codes must work again too.
        let jumped = last.is_some_and(|l| l > step + NEAR);
        for s in step.saturating_sub(NEAR)..=step + NEAR {
            let new = !self.used.contains(&s) && (jumped || last.is_none_or(|l| s > l));
            let same: bool = code(&secret, s).as_bytes().ct_eq(typed.as_bytes()).into();
            if same && new {
                self.used.push(s);
                let old = self.used.len().saturating_sub(USED);
                self.used.drain(..old);
                return Checked::Right;
            }
        }
        if jumped || now < BEFORE_US {
            Checked::Clock
        } else {
            Checked::Wrong
        }
    }
}

/// Seconds since 1970, by the clock of the device.
#[cfg(not(test))]
pub fn now() -> u64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    now.map_or(0, |d| d.as_secs())
}

#[cfg(test)]
thread_local! {
    pub static CLOCK: std::cell::Cell<u64> = const { std::cell::Cell::new(BEFORE_US + 1_000_000) };
}

#[cfg(test)]
pub fn now() -> u64 {
    CLOCK.get()
}

#[cfg(test)]
pub fn code_of(secret: &str, now: u64) -> String {
    const LETTERS: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let bits: String = secret
        .chars()
        .map(|c| format!("{:05b}", LETTERS.find(c).unwrap()))
        .collect();
    let bytes: Vec<u8> = bits
        .as_bytes()
        .as_chunks::<8>()
        .0
        .iter()
        .map(|b| u8::from_str_radix(std::str::from_utf8(b).unwrap(), 2).unwrap())
        .collect();
    code(&bytes, now / STEP)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = BEFORE_US + 1_000_000;

    fn new() -> (Codes, String, Vec<String>) {
        let s = Secret::new();
        let first = code_of(&s.text(), NOW);
        let (codes, recovery) = s.accept(&first, NOW).unwrap();
        (codes, s.text(), recovery)
    }

    /// RFC 6238, appendix B. It shows eight digits, and six are the end of them.
    #[test]
    fn the_codes_are_those_of_the_standard() {
        for (time, want) in [
            (59, "287082"),
            (1_111_111_109, "081804"),
            (1_111_111_111, "050471"),
            (1_234_567_890, "005924"),
            (2_000_000_000, "279037"),
            (20_000_000_000, "353130"),
        ] {
            assert_eq!(code(b"12345678901234567890", time / STEP), want);
        }
        let s = Secret(*b"12345678901234567890");
        assert_eq!(s.text(), "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ");
        assert_eq!(
            s.link("Zoë B", "kvm:8443"),
            "otpauth://totp/Gluur:Zo%C3%AB%20B%20-%20kvm%3A8443?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ&issuer=Gluur"
        );
    }

    #[test]
    fn a_code_works_once_and_only_around_its_time() {
        let (mut c, s, _) = new();
        // The one that turned it on is used up too.
        assert_eq!(c.check(&code_of(&s, NOW), NOW), Checked::Wrong);
        let next = code_of(&s, NOW + STEP);
        assert_eq!(c.check(&next, NOW + STEP), Checked::Right);
        assert_eq!(c.check(&next, NOW + STEP), Checked::Wrong);
        assert_eq!(c.check(&next, NOW + 2 * STEP), Checked::Wrong);

        let at = NOW + 100 * STEP;
        for (off, want) in [
            (-2, Checked::Wrong),
            (2, Checked::Wrong),
            (-1, Checked::Right),
            (1, Checked::Right),
            // An older one than the last does not work, although nobody used it.
            (0, Checked::Wrong),
        ] {
            let typed = code_of(&s, at.saturating_add_signed(off * STEP as i64));
            assert_eq!(c.check(&typed, at), want, "{off}");
        }
        assert_eq!(c.check("", at), Checked::Wrong);
    }

    #[test]
    fn a_wrong_clock_does_not_end_the_codes() {
        let (mut c, s, recovery) = new();
        // Without a battery the clock begins in 1970.
        assert_eq!(c.check(&code_of(&s, NOW + STEP), 1000), Checked::Clock);
        assert_eq!(
            c.check(&recovery[0].replace('-', ""), 1000),
            Checked::Recovery
        );
        // Once it is a year ahead, and somebody logs in with an app that is wrong too. Then it is right again.
        let ahead = NOW + 365 * 86400;
        assert_eq!(c.check(&code_of(&s, ahead), ahead), Checked::Right);
        let now = NOW + 10 * STEP;
        assert_eq!(c.check("000000", now), Checked::Clock);
        let code = code_of(&s, now);
        assert_eq!(c.check(&code, now), Checked::Right);
        assert_eq!(c.check(&code, now), Checked::Clock);
        assert_eq!(c.check(&code_of(&s, ahead), ahead), Checked::Wrong);
    }

    #[test]
    fn recovery_codes_work_once_and_new_ones_end_the_old() {
        let (mut c, _, recovery) = new();
        assert_eq!((recovery.len(), c.left()), (10, 10));
        let bare = |s: &String| s.replace('-', "");
        assert_eq!(c.check(&bare(&recovery[3]), NOW), Checked::Recovery);
        assert_eq!(c.check(&bare(&recovery[3]), NOW), Checked::Wrong);
        assert_eq!(c.left(), 9);
        let new = c.renew();
        assert_eq!(c.check(&bare(&recovery[4]), NOW), Checked::Wrong);
        assert_eq!(c.check(&bare(&new[4]), NOW), Checked::Recovery);
        let text = toml::to_string(&c).unwrap();
        assert!(!text.contains(&bare(&new[5])), "{text}");
    }
}
