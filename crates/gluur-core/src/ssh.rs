//! Public keys for SSH, in the form of `authorized_keys`: `ssh-ed25519 AAAA... name`, one in each line.
//!
//! The page, the import and the starting process all use this one check. It is strict, because one line that the SSH server reads in another
//! way than we do could start a program or let somebody in. The forms are those of RFC 4253, 6.6, RFC 5656, 3.1, RFC 8709, 4, and
//! `PROTOCOL.u2f` of OpenSSH.

use base64::Engine;
use base64::prelude::BASE64_STANDARD as BASE64;

use crate::names;

/// The most that somebody can store.
pub const KEYS_MAX: usize = 50;
pub const TEXT_MAX: usize = 32 * 1024;
/// A file from before may be longer. It is read up to this.
pub const FILE_MAX: usize = 64 * 1024;
const NAME_MAX: usize = 100;

/// An SSH server of today takes shorter ones too, but nobody should use them.
const RSA_NEW: usize = 2048;
/// What the SSH server takes at least.
const RSA_OLD: usize = 1024;
const RSA_MOST: usize = 16384;

const KINDS: [&str; 7] = [
    "ssh-ed25519",
    "ecdsa-sha2-nistp256",
    "ecdsa-sha2-nistp384",
    "ecdsa-sha2-nistp521",
    "ssh-rsa",
    "sk-ssh-ed25519@openssh.com",
    "sk-ecdsa-sha2-nistp256@openssh.com",
];

/// What is wrong with a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// It is the secret half.
    Private,
    /// Something in front of the key, which could start a program.
    Options,
    Certificate,
    /// DSA, which SSH servers no longer take.
    Dsa,
    /// No kind of key that we know.
    Kind,
    /// Something is missing, too much, or not what the line says.
    Damaged,
    /// RSA with too few bits.
    Weak,
    /// A sign that nobody can see.
    Sign,
    TooLong,
    TooMany,
}

impl Why {
    /// For the page.
    pub fn word(self) -> &'static str {
        match self {
            Why::Private => "private",
            Why::Options => "options",
            Why::Certificate => "certificate",
            Why::Dsa => "dsa",
            Why::Kind => "kind",
            Why::Damaged => "damaged",
            Why::Weak => "weak",
            Why::Sign => "sign",
            Why::TooLong => "long",
            Why::TooMany => "many",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Wrong {
    pub line: usize,
    pub why: Why,
}

/// One key. Its name is only for people.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key {
    kind: &'static str,
    data: Vec<u8>,
    name: String,
}

impl Key {
    pub fn kind(&self) -> &'static str {
        self.kind
    }

    /// What the fingerprint is made of.
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// The same key with another name. Nothing changes if nobody could see the new one.
    pub fn named(mut self, name: &str) -> Self {
        let name = names::clean(name, NAME_MAX);
        if !name.is_empty() {
            self.name = name;
        }
        self
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// The line for the file.
    pub fn line(&self) -> String {
        let line = format!("{} {} {}", self.kind, BASE64.encode(&self.data), self.name);
        line.trim_end().to_owned()
    }

    pub fn is_same(&self, other: &Key) -> bool {
        self.data == other.data
    }
}

/// The keys as a file of their own.
pub fn lines(keys: &[Key]) -> String {
    keys.iter().map(|k| k.line() + "\n").collect()
}

/// The parts of a key, each with its length before it.
struct Parts<'a>(&'a [u8]);

impl<'a> Parts<'a> {
    fn next(&mut self) -> Option<&'a [u8]> {
        let (n, rest) = self.0.split_first_chunk::<4>()?;
        let n = usize::try_from(u32::from_be_bytes(*n)).ok()?;
        let part = rest.get(..n)?;
        self.0 = &rest[n..];
        Some(part)
    }

    /// The bits of a number above zero, in its only right form.
    fn number(&mut self) -> Option<(usize, &'a [u8])> {
        let part = self.next()?;
        let digits = match part {
            [0, rest @ ..] if rest.first().is_some_and(|b| b & 0x80 != 0) => rest,
            [1..=0x7f, ..] => part,
            _ => return None,
        };
        let empty = digits.first()?.leading_zeros() as usize;
        Some((digits.len() * 8 - empty, digits))
    }
}

/// Whether the inside of a key is complete and of this kind.
fn check(kind: &str, data: &[u8], least: usize) -> Result<(), Why> {
    let mut parts = Parts(data);
    let mut good = || {
        if parts.next()? != kind.as_bytes() {
            return None;
        }
        let curve = match kind {
            "ecdsa-sha2-nistp256" | "sk-ecdsa-sha2-nistp256@openssh.com" => Some(("nistp256", 32)),
            "ecdsa-sha2-nistp384" => Some(("nistp384", 48)),
            "ecdsa-sha2-nistp521" => Some(("nistp521", 66)),
            _ => None,
        };
        let mut bits = usize::MAX;
        if let Some((name, size)) = curve {
            let same = parts.next()? == name.as_bytes();
            let point = parts.next()?;
            // Both halves of the point, which begins with a 4.
            if !same || point.len() != 1 + 2 * size || point[0] != 4 {
                return None;
            }
        } else if kind == "ssh-rsa" {
            let (_, exponent) = parts.number()?;
            let (size, modulus) = parts.number()?;
            let odd = |n: &[u8]| n.last().is_some_and(|b| b & 1 == 1);
            if !odd(exponent)
                || exponent == [1]
                || exponent.len() > 8
                || !odd(modulus)
                || size > RSA_MOST
            {
                return None;
            }
            bits = size;
        } else if parts.next()?.len() != 32 {
            return None;
        }
        // What it is for, normally `ssh:`.
        if kind.starts_with("sk-") && parts.next()?.is_empty() {
            return None;
        }
        parts.0.is_empty().then_some(bits)
    };
    match good() {
        None => Err(Why::Damaged),
        Some(bits) if bits < least => Err(Why::Weak),
        Some(_) => Ok(()),
    }
}

fn key(line: &str, least: usize) -> Result<Key, Why> {
    if line.chars().any(char::is_control) {
        return Err(Why::Sign);
    }
    let first = line.split(' ').next().unwrap_or_default();
    let Some(kind) = KINDS.into_iter().find(|k| *k == first) else {
        let dsa = |w: &str| w == "ssh-dss";
        return Err(if dsa(first) {
            Why::Dsa
        } else if first.contains("-cert-v01@") {
            Why::Certificate
        } else if line
            .split(' ')
            .skip(1)
            .any(|w| KINDS.contains(&w) || dsa(w) || w.contains("-cert-v01@"))
        {
            Why::Options
        } else {
            Why::Kind
        });
    };
    let rest = line[kind.len()..].trim_start();
    let (text, name) = rest.split_once(' ').unwrap_or((rest, ""));
    let data = BASE64.decode(text).map_err(|_| Why::Damaged)?;
    check(kind, &data, least)?;
    Ok(Key {
        kind,
        data,
        name: names::clean(name, NAME_MAX),
    })
}

fn read(text: &str, least: usize) -> Result<Vec<Key>, Wrong> {
    let lines = || text.lines().map(str::trim).enumerate();
    // Before anything else, so that nobody hears only that a secret has the wrong form.
    let private = |l: &str| {
        l.starts_with("-----BEGIN") && l.contains("PRIVATE KEY")
            || l.starts_with("PuTTY-User-Key-File")
    };
    if let Some((i, _)) = lines().find(|(_, l)| private(l)) {
        return Err(Wrong {
            line: i + 1,
            why: Why::Private,
        });
    }
    lines()
        .filter(|(_, l)| !l.is_empty() && !l.starts_with('#'))
        .map(|(i, l)| key(l, least).map_err(|why| Wrong { line: i + 1, why }))
        .collect()
}

/// Reads what somebody wants to add: all of it is good, or the first wrong line. It can be empty.
pub fn read_new(text: &str) -> Result<Vec<Key>, Wrong> {
    let line = |n| text.lines().count().min(n);
    if text.len() > TEXT_MAX {
        return Err(Wrong {
            line: line(1),
            why: Why::TooLong,
        });
    }
    let keys = read(text, RSA_NEW)?;
    if keys.len() > KEYS_MAX {
        return Err(Wrong {
            line: line(KEYS_MAX + 1),
            why: Why::TooMany,
        });
    }
    Ok(keys)
}

/// Reads what is stored. As for the system, one wrong line makes all of it count as nothing.
pub fn read_stored(text: &str) -> Result<Vec<Key>, Wrong> {
    read(text, RSA_OLD)
}

/// The file with these keys added. What was there stays as it is, with comments. Nothing in a damaged file counts, so it is replaced. `None`:
/// that would be too much.
pub fn add(old: &str, new: &[Key]) -> Option<String> {
    let (mut keys, mut text) = match read_stored(old) {
        Ok(keys) => (keys, old.trim_end().to_owned()),
        Err(_) => (Vec::new(), String::new()),
    };
    if !text.is_empty() {
        text.push('\n');
    }
    for key in new {
        if keys.iter().any(|k| k.is_same(key)) {
            continue;
        }
        text += &format!("{}\n", key.line());
        keys.push(key.clone());
    }
    (keys.len() <= KEYS_MAX && text.len() <= TEXT_MAX).then_some(text)
}

/// The file without this key. It is empty when no key is left.
pub fn remove(old: &str, gone: &Key) -> String {
    let left = |l: &&str| key(l.trim(), RSA_OLD).map_or(true, |k| !k.is_same(gone));
    let text: String = old.lines().filter(left).map(|l| format!("{l}\n")).collect();
    match read_stored(&text) {
        Ok(keys) if keys.is_empty() => String::new(),
        _ => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(data: &[u8]) -> Vec<u8> {
        [&(data.len() as u32).to_be_bytes()[..], data].concat()
    }

    fn line(kind: &str, parts: &[&[u8]]) -> String {
        let all: Vec<u8> = parts.iter().flat_map(|p| part(p)).collect();
        format!("{kind} {}", BASE64.encode(all))
    }

    fn ed(n: u8) -> String {
        line("ssh-ed25519", &[b"ssh-ed25519", &[n; 32]])
    }

    fn why(text: &str) -> (usize, Why) {
        let w = read_new(text).expect_err(text);
        (w.line, w.why)
    }

    #[test]
    fn a_key_is_complete_or_wrong() {
        let point = |n: usize| [&[4u8][..], &vec![7; 2 * n]].concat();
        let rsa = |bits: usize| [&[0u8][..], &vec![0xff; bits / 8]].concat();
        let good = [
            ed(1),
            line(
                "ecdsa-sha2-nistp256",
                &[b"ecdsa-sha2-nistp256", b"nistp256", &point(32)],
            ),
            line(
                "ecdsa-sha2-nistp384",
                &[b"ecdsa-sha2-nistp384", b"nistp384", &point(48)],
            ),
            line(
                "ecdsa-sha2-nistp521",
                &[b"ecdsa-sha2-nistp521", b"nistp521", &point(66)],
            ),
            line("ssh-rsa", &[b"ssh-rsa", &[1, 0, 1], &rsa(2048)]),
            line(
                "sk-ssh-ed25519@openssh.com",
                &[b"sk-ssh-ed25519@openssh.com", &[1; 32], b"ssh:"],
            ),
            line(
                "sk-ecdsa-sha2-nistp256@openssh.com",
                &[
                    b"sk-ecdsa-sha2-nistp256@openssh.com",
                    b"nistp256",
                    &point(32),
                    b"ssh:",
                ],
            ),
        ];
        for l in &good {
            let keys = read_new(&format!("\r\n# mine\r\n  {l}   me at  home \r\n")).expect(l);
            assert_eq!((keys.len(), keys[0].name()), (1, "me at home"));
            assert_eq!(keys[0].line(), format!("{l} me at home"));
            // Each letter that is missing or too much, and each other kind in front.
            for n in l.find(' ').unwrap()..l.len() {
                assert_eq!(why(&l[..n]).1, Why::Damaged, "{}", &l[..n]);
            }
            let data = keys[0].data();
            for bad in [&data[..data.len() - 1], &[data, &[0]].concat()] {
                assert_eq!(
                    why(&format!("{} {}", keys[0].kind(), BASE64.encode(bad))).1,
                    Why::Damaged
                );
            }
            for other in KINDS.into_iter().filter(|k| *k != keys[0].kind()) {
                assert_eq!(
                    why(&format!("{other} {}", BASE64.encode(data))).1,
                    Why::Damaged
                );
            }
        }
        for bad in [
            line("ssh-ed25519", &[b"ssh-ed25519", &[1; 31]]),
            line("ssh-ed25519", &[b"ssh-ed25519", &[1; 33]]),
            line(
                "ecdsa-sha2-nistp256",
                &[b"ecdsa-sha2-nistp256", b"nistp384", &point(32)],
            ),
            line(
                "ecdsa-sha2-nistp256",
                &[b"ecdsa-sha2-nistp256", b"nistp256", &point(48)],
            ),
            line(
                "ecdsa-sha2-nistp256",
                &[b"ecdsa-sha2-nistp256", b"nistp256", &[2; 65]],
            ),
            line("ssh-rsa", &[b"ssh-rsa", &[1, 0, 1], &rsa(2048)[1..]]),
            line("ssh-rsa", &[b"ssh-rsa", &[], &rsa(2048)]),
            line("ssh-rsa", &[b"ssh-rsa", &[1], &rsa(2048)]),
            line("ssh-rsa", &[b"ssh-rsa", &[4], &rsa(2048)]),
            line("ssh-rsa", &[b"ssh-rsa", &[1, 0, 1], &rsa(16392)]),
            line(
                "sk-ssh-ed25519@openssh.com",
                &[b"sk-ssh-ed25519@openssh.com", &[1; 32], b""],
            ),
        ] {
            assert_eq!(why(&bad).1, Why::Damaged, "{bad}");
        }
        let short = line("ssh-rsa", &[b"ssh-rsa", &[3], &rsa(1024)]);
        assert_eq!(why(&short).1, Why::Weak);
        assert!(read_stored(&short).is_ok());
        assert!(read_stored(&line("ssh-rsa", &[b"ssh-rsa", &[3], &rsa(1016)])).is_err());
    }

    #[test]
    fn a_wrong_line_is_named_with_its_reason() {
        let k = ed(1);
        for (bad, reason) in [
            ("-----BEGIN OPENSSH PRIVATE KEY-----", Why::Private),
            ("-----BEGIN RSA PRIVATE KEY-----", Why::Private),
            ("PuTTY-User-Key-File-3: ssh-ed25519", Why::Private),
            (&format!("command=\"rm -rf /\" {k}"), Why::Options),
            (&format!("no-pty,from=\"192.0.2.1\" {k} me"), Why::Options),
            ("ssh-dss AAAA", Why::Dsa),
            ("ssh-ed25519-cert-v01@openssh.com AAAA", Why::Certificate),
            ("ssh-ed448 AAAA", Why::Kind),
            ("SSH-ED25519 AAAA", Why::Kind),
            ("hello", Why::Kind),
            ("\u{feff}ssh-ed25519 AAAA", Why::Kind),
            (&format!("{k} a\u{1b}[2Jb"), Why::Sign),
            (&format!("{k} a\rssh-rsa"), Why::Sign),
            (&format!("{k}="), Why::Damaged),
        ] {
            assert_eq!(
                why(&format!("# a\n{k}\n\n{bad}\n{k}")),
                (4, reason),
                "{bad}"
            );
        }
        // A secret counts before other mistakes.
        assert_eq!(why("hello\n-----BEGIN PRIVATE KEY-----"), (2, Why::Private));
        assert_eq!(why(&"x".repeat(TEXT_MAX + 1)).1, Why::TooLong);
        let many = |n: u8| (0..n).map(|i| ed(i) + "\n").collect::<String>();
        assert_eq!(why(&many(51)), (51, Why::TooMany));
        assert_eq!(read_new(&many(50)).unwrap().len(), 50);
        assert_eq!(read_new("# nothing\n\n").unwrap(), []);
        assert_eq!(read_new("").unwrap(), []);
    }

    #[test]
    fn keys_are_added_and_removed_and_the_rest_stays() {
        let key = |n| read_new(&format!("{} key {n}", ed(n))).unwrap().remove(0);
        let old = format!("# from the card\n{} old", ed(1));
        let both = add(&old, &[key(2), key(1), key(2)]).unwrap();
        assert_eq!(both, format!("{old}\n{} key 2\n", ed(2)));
        assert_eq!(
            remove(&both, &key(1)),
            format!("# from the card\n{} key 2\n", ed(2))
        );
        assert_eq!(remove(&remove(&both, &key(1)), &key(2)), "");
        assert_eq!(remove(&both, &key(3)), both);
        // Nobody could log in with the good line of this file before, so nobody can afterwards.
        assert_eq!(
            add(&format!("{}\nrubbish\n", ed(1)), &[key(2)]).unwrap(),
            format!("{} key 2\n", ed(2))
        );
        assert_eq!(add("", &[key(2)]).unwrap(), format!("{} key 2\n", ed(2)));
        let many: Vec<_> = (0..51).map(key).collect();
        assert!(add("", &many).is_none() && add("", &many[..50]).is_some());
    }

    #[test]
    fn random_text_does_no_harm() {
        let mut random = crate::random::Random::new(7);
        let good = format!("{} me\n{} you\n", ed(1), ed(2));
        for _ in 0..20_000 {
            let mut text = good.clone().into_bytes();
            for _ in 0..1 + random.below(4) {
                let i = random.below(text.len() as u64) as usize;
                text[i] = random.number() as u8;
            }
            let text = String::from_utf8_lossy(&text);
            for k in read_stored(&text).unwrap_or_default() {
                assert_eq!(read_stored(&k.line()).unwrap(), [k]);
            }
        }
    }
}
