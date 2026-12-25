//! Passkeys: what a server must check of WebAuthn Level 3 (sections 7.1 and 7.2), when it does not ask who made the key.
//!
//! A passkey is always more than the device that holds it: the person also proves who they are to that device, with a finger, a face or
//! a PIN ("user verification"). So it replaces the password.

use std::net::IpAddr;
use std::time::{Duration, Instant};

use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD as BASE64;
use ring::{hmac, signature};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::files::{hex, random, unhex};

pub const PASSKEYS_MAX: usize = 16;
const NAME_MAX: usize = 60;
/// The specification allows ids up to this size.
const ID_MAX: usize = 1023;
/// How long a person may take. The page tells the browser the same time.
pub const TIME: Duration = Duration::from_secs(180);

pub fn encode(b: &[u8]) -> String {
    BASE64.encode(b)
}

fn decode(s: &str) -> Option<Vec<u8>> {
    BASE64.decode(s).ok()
}

/// A page of ours, as the browser names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Site {
    /// `https://`, name and port.
    pub origin: String,
    /// Only the name. A passkey belongs to it, and works for no other.
    pub name: String,
}

impl Site {
    /// `None` if passkeys cannot work there: browsers allow them for names only, not for numbers.
    pub fn new(host: &str) -> Option<Self> {
        let host = host.to_ascii_lowercase();
        let (name, port) = host.split_once(':').unwrap_or((&host, "443"));
        let letters = |c: u8| c.is_ascii_alphanumeric() || c == b'-' || c == b'.';
        let good = !name.is_empty()
            && name.len() <= 253
            && name.bytes().all(letters)
            && port.parse::<u16>().is_ok()
            // This also finds `127.1`: no real name ends in a number.
            && !name.trim_end_matches('.').ends_with(|c: char| c.is_ascii_digit())
            && name.parse::<IpAddr>().is_err();
        good.then(|| Site {
            origin: format!("https://{host}"),
            name: name.to_owned(),
        })
    }
}

/// Questions that only the right key can answer, each only once and only for a short time.
///
/// We remember only those that were answered well. So nobody can fill our memory or push out the question of somebody else.
pub struct Questions {
    key: hmac::Key,
    start: Instant,
    used: Vec<([u8; 16], Instant)>,
}

impl Default for Questions {
    fn default() -> Self {
        Questions {
            key: hmac::Key::new(hmac::HMAC_SHA256, &random::<32>()),
            start: Instant::now(),
            used: Vec::new(),
        }
    }
}

impl Questions {
    const LENGTH: usize = 16 + 8 + 32;

    fn message(random: &[u8], end: u64, purpose: &str) -> Vec<u8> {
        [random, &end.to_be_bytes(), purpose.as_bytes()].concat()
    }

    /// Only an answer for the same purpose will fit.
    pub fn ask(&self, purpose: &str, now: Instant) -> String {
        let number: [u8; 16] = random();
        let end = (now + TIME).duration_since(self.start).as_millis() as u64;
        let tag = hmac::sign(&self.key, &Self::message(&number, end, purpose));
        encode(&[&number, &end.to_be_bytes()[..], tag.as_ref()].concat())
    }

    /// The number of the question, for [`Self::done`].
    fn check(&self, question: &str, purpose: &str, now: Instant) -> Option<[u8; 16]> {
        let q = decode(question).filter(|q| q.len() == Self::LENGTH)?;
        let (number, rest) = q.split_first_chunk::<16>()?;
        let (end, tag) = rest.split_first_chunk::<8>()?;
        let end = u64::from_be_bytes(*end);
        hmac::verify(&self.key, &Self::message(number, end, purpose), tag).ok()?;
        let fresh = now.duration_since(self.start).as_millis() < u128::from(end);
        let new = !self.used.iter().any(|(n, _)| n == number);
        (fresh && new).then_some(*number)
    }

    /// Whether this is the answer to a question for this purpose. It counts once.
    pub fn redeem(&mut self, question: &str, purpose: &str, now: Instant) -> bool {
        let number = self.check(question, purpose, now);
        number.map(|n| self.done(n, now)).is_some()
    }

    fn done(&mut self, number: [u8; 16], now: Instant) {
        self.used.retain(|(_, end)| now < *end);
        self.used.push((number, now + TIME));
    }
}

/// What the browser says about what it signed.
#[derive(Deserialize)]
struct ClientData {
    r#type: String,
    challenge: String,
    origin: String,
    #[serde(rename = "crossOrigin", default)]
    cross_origin: bool,
}

/// What the key says: 32 bytes for the name of the site, a byte of flags, a counter, and more.
struct KeyData<'a> {
    count: u32,
    /// The id of a new passkey.
    id: Option<&'a [u8]>,
}

const PRESENT: u8 = 1;
const VERIFIED: u8 = 1 << 2;
const NEW: u8 = 1 << 6;

impl<'a> KeyData<'a> {
    fn read(data: &'a [u8], site: &Site) -> Option<Self> {
        let (name, rest) = data.split_first_chunk::<32>()?;
        let (&flags, rest) = rest.split_first()?;
        let (count, rest) = rest.split_first_chunk::<4>()?;
        let ours = name[..] == Sha256::digest(&site.name)[..];
        if !ours || flags & (PRESENT | VERIFIED) != PRESENT | VERIFIED {
            return None;
        }
        let id = if flags & NEW == 0 {
            None
        } else {
            // First comes the model of the key.
            let (length, rest) = rest.get(16..)?.split_first_chunk::<2>()?;
            Some(rest.get(..u16::from_be_bytes(*length).into())?)
        };
        Some(KeyData {
            count: u32::from_be_bytes(*count),
            id,
        })
    }
}

/// The kinds of keys that we accept, with the names that the page uses for them (COSE algorithms).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Kind {
    /// ECDSA with P-256 and SHA-256: almost all.
    P256,
    Ed25519,
    /// RSA with 2048 bits, which some Windows computers use.
    Rsa2048,
}

/// What stands before the key itself in the form in which browsers give it (SubjectPublicKeyInfo). For these kinds and sizes it is always
/// the same, so we need no parser for that form.
const FORMS: [(Kind, i32, &[u8], usize); 3] = [
    (
        Kind::P256,
        -7,
        &[
            0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06,
            0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
        ],
        65,
    ),
    (
        Kind::Ed25519,
        -8,
        &[
            0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
        ],
        32,
    ),
    (
        Kind::Rsa2048,
        -257,
        &[
            0x30, 0x82, 0x01, 0x22, 0x30, 0x0d, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d,
            0x01, 0x01, 0x01, 0x05, 0x00, 0x03, 0x82, 0x01, 0x0f, 0x00,
        ],
        270,
    ),
];

impl Kind {
    fn verify(self, key: &[u8], message: &[u8], signature: &[u8]) -> bool {
        let how: &dyn signature::VerificationAlgorithm = match self {
            Kind::P256 => &signature::ECDSA_P256_SHA256_ASN1,
            Kind::Ed25519 => &signature::ED25519,
            Kind::Rsa2048 => &signature::RSA_PKCS1_2048_8192_SHA256,
        };
        let key = signature::UnparsedPublicKey::new(how, key);
        key.verify(message, signature).is_ok()
    }
}

/// A passkey as we keep it. Nothing in it is secret.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Passkey {
    pub id: String,
    /// What the person calls it.
    pub name: String,
    /// The name of the device in the browser when it was made.
    pub site: String,
    kind: Kind,
    key: String,
    /// Some keys count how often they were used. A smaller number than before means that there is a copy.
    count: u32,
}

/// What the page sends after the browser made a passkey.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct New {
    pub id: String,
    pub name: String,
    pub client: String,
    pub data: String,
    pub key: String,
    pub algorithm: i32,
}

/// What the page sends to log in.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Answer {
    pub id: String,
    pub client: String,
    pub data: String,
    pub signature: String,
}

impl Questions {
    /// Checks what the browser says, and returns the bytes of it.
    fn client(
        &self,
        text: &str,
        kind: &str,
        purpose: &str,
        site: &Site,
        now: Instant,
    ) -> Option<(Vec<u8>, [u8; 16])> {
        let bytes = decode(text)?;
        let c: ClientData = serde_json::from_slice(&bytes).ok()?;
        let good = c.r#type == kind && c.origin == site.origin && !c.cross_origin;
        let number = self.check(&c.challenge, purpose, now)?;
        good.then_some((bytes, number))
    }

    /// Checks a new passkey.
    pub fn accept(
        &mut self,
        new: &New,
        purpose: &str,
        site: &Site,
        now: Instant,
    ) -> Option<Passkey> {
        let (_, number) = self.client(&new.client, "webauthn.create", purpose, site, now)?;
        let data = decode(&new.data)?;
        let id = decode(&new.id).filter(|i| (1..=ID_MAX).contains(&i.len()))?;
        let data = KeyData::read(&data, site)?;
        if data.id != Some(&id[..]) {
            return None;
        }
        let key = decode(&new.key)?;
        let form = FORMS.iter().find(|f| f.1 == new.algorithm)?;
        let key = key.strip_prefix(form.2).filter(|k| k.len() == form.3)?;
        let name: String = new.name.chars().filter(|c| !c.is_control()).collect();
        let name: String = name.trim().chars().take(NAME_MAX).collect();
        self.done(number, now);
        Some(Passkey {
            id: encode(&id),
            name: if name.is_empty() {
                "Passkey".into()
            } else {
                name
            },
            site: site.name.clone(),
            kind: form.0,
            key: hex(key),
            count: data.count,
        })
    }

    /// Checks an answer of this passkey, and returns the new count.
    pub fn verify(
        &mut self,
        answer: &Answer,
        passkey: &Passkey,
        purpose: &str,
        site: &Site,
        now: Instant,
    ) -> Option<u32> {
        let (client, number) = self.client(&answer.client, "webauthn.get", purpose, site, now)?;
        let mut message = decode(&answer.data)?;
        let count = KeyData::read(&message, site)?.count;
        message.extend_from_slice(&Sha256::digest(&client));
        let ours = passkey.id == answer.id && passkey.site == site.name;
        if !ours || !passkey.fits(&message, &decode(&answer.signature)?) {
            return None;
        }
        self.done(number, now);
        // Both zero: this one does not count.
        let copied = count <= passkey.count && (count, passkey.count) != (0, 0);
        if copied {
            crate::log(&format!(
                "refused the passkey {:?}: its counter went back, so there may be a copy of it",
                passkey.name
            ));
        }
        (!copied).then_some(count)
    }
}

impl Passkey {
    fn fits(&self, message: &[u8], signature: &[u8]) -> bool {
        let key = match self.kind {
            Kind::P256 => unhex::<65>(&self.key).map(|k| k.to_vec()),
            Kind::Ed25519 => unhex::<32>(&self.key).map(|k| k.to_vec()),
            Kind::Rsa2048 => unhex::<270>(&self.key).map(|k| k.to_vec()),
        };
        key.is_some_and(|k| self.kind.verify(&k, message, signature))
    }

    pub fn used(&mut self, count: u32) -> bool {
        let changed = self.count != count;
        self.count = count;
        changed
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use ring::rand::SystemRandom;
    use ring::signature::{EcdsaKeyPair, Ed25519KeyPair, KeyPair};
    use serde_json::json;

    /// What a phone or a security key does.
    pub struct SoftKey {
        pair: EcdsaKeyPair,
        pub id: Vec<u8>,
        pub count: u32,
        pub flags: u8,
    }

    impl SoftKey {
        pub fn new() -> Self {
            let how = &signature::ECDSA_P256_SHA256_ASN1_SIGNING;
            let r = SystemRandom::new();
            let made = EcdsaKeyPair::generate_pkcs8(how, &r).unwrap();
            SoftKey {
                pair: EcdsaKeyPair::from_pkcs8(how, made.as_ref(), &r).unwrap(),
                id: random::<20>().to_vec(),
                count: 0,
                flags: PRESENT | VERIFIED,
            }
        }

        fn data(&self, site: &Site, new: bool) -> Vec<u8> {
            let mut d = Sha256::digest(&site.name).to_vec();
            d.push(self.flags | if new { NEW } else { 0 });
            d.extend_from_slice(&self.count.to_be_bytes());
            if new {
                d.extend_from_slice(&[0; 16]);
                d.extend_from_slice(&(self.id.len() as u16).to_be_bytes());
                d.extend_from_slice(&self.id);
            }
            d
        }

        pub fn make(&self, question: &str, site: &Site) -> New {
            let key = [FORMS[0].2, self.pair.public_key().as_ref()].concat();
            New {
                id: encode(&self.id),
                name: " My\nphone ".into(),
                client: client("webauthn.create", question, &site.origin),
                data: encode(&self.data(site, true)),
                key: encode(&key),
                algorithm: -7,
            }
        }

        pub fn answer(&self, question: &str, site: &Site) -> Answer {
            let client = client("webauthn.get", question, &site.origin);
            let data = self.data(site, false);
            let hash = Sha256::digest(decode(&client).unwrap());
            let message = [&data[..], &hash[..]].concat();
            let signature = self.pair.sign(&SystemRandom::new(), &message).unwrap();
            Answer {
                id: encode(&self.id),
                client,
                data: encode(&data),
                signature: encode(signature.as_ref()),
            }
        }
    }

    fn client(kind: &str, question: &str, origin: &str) -> String {
        let c =
            json!({ "type": kind, "challenge": question, "origin": origin, "crossOrigin": false });
        encode(c.to_string().as_bytes())
    }

    pub fn site() -> Site {
        Site::new("kvm.example.org:8443").unwrap()
    }

    fn made(q: &mut Questions, key: &SoftKey) -> Passkey {
        let now = Instant::now();
        let new = key.make(&q.ask("new", now), &site());
        q.accept(&new, "new", &site(), now).unwrap()
    }

    #[test]
    fn only_names_can_have_passkeys() {
        let s = Site::new("KVM.example.org").unwrap();
        assert_eq!(
            (&s.name[..], &s.origin[..]),
            ("kvm.example.org", "https://kvm.example.org")
        );
        assert_eq!(Site::new("localhost:8443").unwrap().name, "localhost");
        for bad in [
            "",
            ":1",
            "10.0.0.5",
            "10.0.0.5:8443",
            "[::1]:8443",
            "127.1",
            "a b",
            "a:x",
            "a:1:2",
            "é.org",
            "a/b",
        ] {
            assert_eq!(Site::new(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_new_passkey_logs_in() {
        let mut q = Questions::default();
        let key = SoftKey::new();
        let p = made(&mut q, &key);
        assert_eq!((&p.name[..], &p.site[..]), ("Myphone", "kvm.example.org"));
        let now = Instant::now();
        let a = key.answer(&q.ask("login", now), &site());
        assert_eq!(q.verify(&a, &p, "login", &site(), now), Some(0));
        // The same answer again.
        assert_eq!(q.verify(&a, &p, "login", &site(), now), None);
    }

    #[test]
    fn a_question_is_for_one_purpose_and_a_short_time() {
        let mut q = Questions::default();
        let key = SoftKey::new();
        let p = made(&mut q, &key);
        let now = Instant::now();
        let a = key.answer(&q.ask("new", now), &site());
        assert_eq!(q.verify(&a, &p, "login", &site(), now), None);
        let a = key.answer(&q.ask("login", now), &site());
        assert_eq!(q.verify(&a, &p, "login", &site(), now + TIME), None);
        assert!(q.verify(&a, &p, "login", &site(), now + TIME / 2).is_some());
        // Questions of another server, and junk.
        let other = Questions::default().ask("login", now);
        for bad in [&other[..], "", "AAAA", "é", &"A".repeat(75)] {
            let a = key.answer(bad, &site());
            assert_eq!(q.verify(&a, &p, "login", &site(), now), None, "{bad}");
        }
        // Old numbers are forgotten.
        for _ in 0..5 {
            q.done(random(), now);
        }
        q.done(random(), now + 2 * TIME);
        assert_eq!(q.used.len(), 1);
    }

    /// Everything that somebody between the browser and us could change.
    #[test]
    fn a_wrong_answer_does_not_log_in() {
        let mut q = Questions::default();
        let mut key = SoftKey::new();
        let p = made(&mut q, &key);
        let now = Instant::now();
        let good = key.answer(&q.ask("login", now), &site());
        let elsewhere = Site::new("evil.example.org:8443").unwrap();
        let other_port = Site::new("kvm.example.org:1").unwrap();
        let from = |s: &Site| key.answer(&q.ask("login", now), s);
        let question = q.ask("login", now);
        let mut answers = vec![
            from(&elsewhere),
            from(&other_port),
            SoftKey::new().answer(&question, &site()),
            Answer {
                id: encode(b"x"),
                ..good.clone()
            },
            Answer {
                signature: String::new(),
                ..good.clone()
            },
            Answer {
                signature: encode(&[0; 70]),
                ..good.clone()
            },
            Answer {
                data: encode(&[0; 37]),
                ..good.clone()
            },
            Answer {
                data: String::new(),
                ..good.clone()
            },
            Answer {
                client: from(&site()).client,
                ..good.clone()
            },
            Answer {
                client: client("webauthn.create", &question, &site().origin),
                ..good.clone()
            },
        ];
        // A stranger with the id of ours.
        let mut stranger = SoftKey::new();
        stranger.id = key.id.clone();
        answers.push(stranger.answer(&question, &site()));
        // The person did not show who they are.
        key.flags = PRESENT;
        answers.push(key.answer(&question, &site()));
        key.flags = VERIFIED;
        answers.push(key.answer(&question, &site()));
        for a in answers {
            assert_eq!(q.verify(&a, &p, "login", &site(), now), None, "{a:?}");
        }
        assert_eq!(q.verify(&good, &p, "login", &elsewhere, now), None);
        assert!(q.verify(&good, &p, "login", &site(), now).is_some());
    }

    #[test]
    fn a_page_inside_another_page_is_refused() {
        let q = Questions::default();
        let now = Instant::now();
        let c = json!({ "type": "webauthn.get", "challenge": q.ask("login", now), "origin": site().origin, "crossOrigin": true });
        let c = encode(c.to_string().as_bytes());
        assert!(
            q.client(&c, "webauthn.get", "login", &site(), now)
                .is_none()
        );
    }

    #[test]
    fn a_copy_of_a_key_that_counts_is_noticed() {
        let mut q = Questions::default();
        let mut key = SoftKey::new();
        key.count = 5;
        let mut p = made(&mut q, &key);
        for (count, good) in [
            (5, false),
            (6, true),
            (6, false),
            (4, false),
            (0, false),
            (9, true),
        ] {
            key.count = count;
            let now = Instant::now();
            let a = key.answer(&q.ask("login", now), &site());
            let result = q.verify(&a, &p, "login", &site(), now);
            assert_eq!(result.is_some(), good, "{count}");
            result.map(|c| p.used(c));
        }
    }

    #[test]
    fn a_new_passkey_must_fit_what_was_signed() {
        let mut q = Questions::default();
        let key = SoftKey::new();
        let now = Instant::now();
        let good = key.make(&q.ask("new", now), &site());
        let cut = |s: &str| encode(&decode(s).unwrap()[1..]);
        for bad in [
            New {
                id: encode(b"other"),
                ..good.clone()
            },
            New {
                id: String::new(),
                ..good.clone()
            },
            New {
                key: cut(&good.key),
                ..good.clone()
            },
            New {
                key: String::new(),
                ..good.clone()
            },
            New {
                algorithm: -257,
                ..good.clone()
            },
            New {
                algorithm: 0,
                ..good.clone()
            },
            New {
                data: encode(&key.data(&site(), false)),
                ..good.clone()
            },
            New {
                data: cut(&good.data),
                ..good.clone()
            },
            New {
                client: client("webauthn.get", &q.ask("new", now), &site().origin),
                ..good.clone()
            },
        ] {
            assert!(q.accept(&bad, "new", &site(), now).is_none(), "{bad:?}");
        }
        assert!(q.accept(&good, "other", &site(), now).is_none());
        let empty = New {
            name: "\n".into(),
            ..good
        };
        assert_eq!(
            q.accept(&empty, "new", &site(), now).unwrap().name,
            "Passkey"
        );
    }

    #[test]
    fn ed25519_works_too() {
        let pair = Ed25519KeyPair::from_seed_unchecked(&random::<32>()).unwrap();
        let signature = pair.sign(b"text");
        assert!(Kind::Ed25519.verify(pair.public_key().as_ref(), b"text", signature.as_ref()));
        assert!(!Kind::Ed25519.verify(pair.public_key().as_ref(), b"test", signature.as_ref()));
    }

    /// No junk may stop the server.
    #[test]
    fn junk_is_refused() {
        for n in 0..200 {
            let mut data = Sha256::digest(site().name).to_vec();
            data.extend((0..n).map(|_| random::<1>()[0]));
            KeyData::read(&data, &site());
            KeyData::read(&data[n.min(32)..], &site());
        }
    }
}
