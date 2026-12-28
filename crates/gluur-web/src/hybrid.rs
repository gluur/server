//! X25519MLKEM768 for TLS: a key exchange that a quantum computer of later cannot undo, with one of today beside it (RFC 10024).
//!
//! Both parts must be broken before somebody can read what was said. `ring` does the X25519 part as before, and the crate `ml-kem` of
//! RustCrypto the other one. Nobody has reviewed that crate from outside, which is one more reason never to use it alone.
//!
//! Only the side of the server is here. Clients that do not know this take X25519. See notes/tls.md.

use ml_kem::{Ciphertext, Encapsulate, EncapsulationKey768, MlKem768, SharedKey};
use rustls::crypto::ring::kx_group::X25519;
use rustls::crypto::{ActiveKeyExchange, CompletedKeyExchange, SharedSecret, SupportedKxGroup};
use rustls::{Error, NamedGroup, PeerMisbehaved, ProtocolVersion};

/// The length of an ML-KEM-768 key. The rest of what a client sends is its X25519 key, which `ring` checks.
const KEY: usize = 1184;

const WRONG: Error = Error::PeerMisbehaved(PeerMisbehaved::InvalidKeyShare);

pub static X25519_MLKEM768: &dyn SupportedKxGroup = &Hybrid;

#[derive(Debug)]
struct Hybrid;

impl SupportedKxGroup for Hybrid {
    /// This is for a client, and we have none.
    fn start(&self) -> Result<Box<dyn ActiveKeyExchange>, Error> {
        Err(Error::General("only a server can use this".into()))
    }

    fn start_and_complete(&self, share: &[u8]) -> Result<CompletedKeyExchange, Error> {
        complete(share, |key| key.encapsulate())
    }

    fn name(&self) -> NamedGroup {
        NamedGroup::X25519MLKEM768
    }

    fn usable_for_version(&self, version: ProtocolVersion) -> bool {
        version == ProtocolVersion::TLSv1_3
    }
}

/// In all three, the part of ML-KEM comes first.
fn complete(
    share: &[u8],
    encapsulate: impl FnOnce(&EncapsulationKey768) -> (Ciphertext<MlKem768>, SharedKey),
) -> Result<CompletedKeyExchange, Error> {
    let (key, x25519) = share.split_at_checked(KEY).ok_or(WRONG)?;
    // This is the check of FIPS 203, section 7.2, which a server must do: every number in the key is below 3329.
    let key = key.try_into().map_err(|_| WRONG)?;
    let key = EncapsulationKey768::new(key).map_err(|_| WRONG)?;
    // Refuses a wrong length, and a key that leads to a secret of only zeros.
    let x25519 = X25519.start_and_complete(x25519)?;
    let (text, secret) = encapsulate(&key);
    Ok(CompletedKeyExchange {
        group: NamedGroup::X25519MLKEM768,
        pub_key: [&text[..], &x25519.pub_key].concat(),
        // `SharedSecret` clears its memory at the end.
        secret: SharedSecret::from([&secret[..], x25519.secret.secret_bytes()].concat()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::hex;
    use ml_kem::{Decapsulate, Kem, KeyExport};
    use sha2::{Digest, Sha256};

    fn unhex(s: &str) -> Vec<u8> {
        let digits = |i| u8::from_str_radix(&s[i..i + 2], 16).unwrap();
        (0..s.len()).step_by(2).map(digits).collect()
    }

    /// The key of a client for the X25519 part.
    fn x25519() -> Vec<u8> {
        X25519.start().unwrap().pub_key().to_vec()
    }

    fn refused(share: &[u8]) -> bool {
        match X25519_MLKEM768.start_and_complete(share) {
            Ok(_) => false,
            Err(e) => {
                assert_eq!(e, WRONG);
                true
            }
        }
    }

    #[test]
    fn it_matches_the_vectors_of_nist() {
        let (mut secrets, mut keys) = (0, 0);
        let lines = include_str!("ml-kem-768.txt").lines();
        for line in lines.filter(|l| !l.starts_with('#')) {
            let parts: Vec<&str> = line.split(' ').collect();
            match parts[..] {
                ["encapsulate", random, secret, text, key] => {
                    let share = [unhex(key), x25519()].concat();
                    let random = unhex(random);
                    let done = complete(&share, |key| {
                        key.encapsulate_deterministic(random[..].try_into().unwrap())
                    })
                    .unwrap();
                    assert_eq!(
                        (done.pub_key.len(), done.secret.secret_bytes().len()),
                        (1120, 64)
                    );
                    assert_eq!(hex(&Sha256::digest(&done.pub_key[..1088])), text);
                    assert_eq!(hex(&done.secret.secret_bytes()[..32]), secret);
                    secrets += 1;
                }
                ["check", good, key] => {
                    let share = [unhex(key), x25519()].concat();
                    assert_eq!(refused(&share), good == "bad");
                    keys += 1;
                }
                _ => panic!("{line}"),
            }
        }
        assert_eq!((secrets, keys), (25, 10));
    }

    #[test]
    fn both_sides_get_the_same_secret_from_both_parts() {
        let (private, public) = MlKem768::generate_keypair();
        let x25519 = X25519.start().unwrap();
        let share = [&public.to_bytes()[..], x25519.pub_key()].concat();
        let done = X25519_MLKEM768.start_and_complete(&share).unwrap();
        assert_eq!(done.group, NamedGroup::X25519MLKEM768);
        let (text, key) = done.pub_key.split_at(1088);
        let first = private.decapsulate(text.try_into().unwrap());
        let second = x25519.complete(key).unwrap();
        assert_eq!(
            done.secret.secret_bytes(),
            [&first[..], second.secret_bytes()].concat()
        );
        // Another time it is another one.
        let again = X25519_MLKEM768.start_and_complete(&share).unwrap();
        assert_ne!(again.secret.secret_bytes()[..32], first[..]);
        assert_ne!(again.pub_key[1088..], *key);
    }

    #[test]
    fn a_share_that_is_not_right_is_refused() {
        let (_, public) = MlKem768::generate_keypair();
        let good = [&public.to_bytes()[..], &x25519()].concat();
        assert_eq!((good.len(), refused(&good)), (1216, false));
        for length in [0, 1, 32, 1183, 1184, 1185, 1215] {
            assert!(refused(&good[..length]), "{length}");
        }
        assert!(refused(&[&good[..], &[0]].concat()));
        // The parts in the wrong order.
        assert!(refused(&[&good[KEY..], &good[..KEY]].concat()));
        // The two highest numbers that fit in 12 bits, instead of the first two of the key.
        let mut high = good.clone();
        high[..3].fill(0xff);
        assert!(refused(&high));
        // An X25519 key that leads to a secret of only zeros.
        let mut zeros = good.clone();
        zeros[KEY..].fill(0);
        assert!(refused(&zeros));
        assert!(X25519_MLKEM768.start().is_err());
        assert!(!X25519_MLKEM768.usable_for_version(ProtocolVersion::TLSv1_2));
    }
}
