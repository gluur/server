//! Signed requests: RFC 7515, RFC 7517 and RFC 7638, with a P-384 key (ES384).

use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD as URL;
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P384_SHA384_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
use ring::{digest, hmac};
use serde_json::{Value, json};

use crate::{Done, Problem, Why};

/// A new key for an account, PKCS #8.
pub fn new_key() -> Option<Vec<u8>> {
    let new = EcdsaKeyPair::generate_pkcs8(&ECDSA_P384_SHA384_FIXED_SIGNING, &SystemRandom::new());
    new.ok().map(|k| k.as_ref().to_vec())
}

/// Servers give this key in the form of URLs, some of them with `=` at the end.
fn mac_key(text: &str) -> Option<Vec<u8>> {
    let key = URL.decode(text.trim_end_matches('=')).ok()?;
    (!key.is_empty()).then_some(key)
}

pub fn is_mac_key(text: &str) -> bool {
    mac_key(text).is_some()
}

pub struct Account {
    key: EcdsaKeyPair,
    random: SystemRandom,
    /// Its address at the server, as soon as it is known.
    pub address: Option<String>,
}

impl Account {
    pub fn new(key: &[u8]) -> Done<Self> {
        let random = SystemRandom::new();
        let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P384_SHA384_FIXED_SIGNING, key, &random);
        let key = key.map_err(|_| Problem::new(Why::Site, "the key of the account is damaged"))?;
        Ok(Account {
            key,
            random,
            address: None,
        })
    }

    /// `serde_json` puts the names in the order of the alphabet, as RFC 7638 wants it for the sum.
    fn public(&self) -> Value {
        // One byte that says "not compressed", and then both numbers.
        let point = self.key.public_key().as_ref();
        let (x, y) = point[1..].split_at(48);
        json!({ "crv": "P-384", "kty": "EC", "x": URL.encode(x), "y": URL.encode(y) })
    }

    /// The text for a challenge: RFC 8555, 8.1.
    pub fn proof(&self, token: &str) -> String {
        let sum = digest::digest(&digest::SHA256, self.public().to_string().as_bytes());
        format!("{token}.{}", URL.encode(sum))
    }

    /// `None` as the content is a request that only reads.
    pub fn sign(&self, url: &str, nonce: &str, content: Option<&Value>) -> Done<String> {
        let mut head = json!({ "alg": "ES384", "nonce": nonce, "url": url });
        match &self.address {
            Some(a) => head["kid"] = json!(a),
            None => head["jwk"] = self.public(),
        }
        let text = parts(&head, content);
        let sum = self.key.sign(&self.random, text.as_bytes());
        let sum = sum.map_err(|_| Problem::new(Why::Site, "the request cannot be signed"))?;
        Ok(whole(&text, sum.as_ref()).to_string())
    }

    /// Shows the server that this account belongs to one that the owner has there: RFC 8555, 7.3.4.
    pub fn bind(&self, url: &str, id: &str, key: &str) -> Done<Value> {
        let key = mac_key(key).ok_or_else(|| {
            Problem::new(
                Why::Outside,
                "the key for the account is not in the right form",
            )
        })?;
        let head = json!({ "alg": "HS256", "kid": id, "url": url });
        let text = parts(&head, Some(&self.public()));
        let sum = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, &key), text.as_bytes());
        Ok(whole(&text, sum.as_ref()))
    }
}

fn parts(head: &Value, content: Option<&Value>) -> String {
    let content = content.map_or(String::new(), Value::to_string);
    format!("{}.{}", URL.encode(head.to_string()), URL.encode(content))
}

fn whole(text: &str, sum: &[u8]) -> Value {
    let (head, content) = text.split_once('.').unwrap_or_default();
    json!({ "protected": head, "payload": content, "signature": URL.encode(sum) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{ECDSA_P384_SHA384_FIXED, UnparsedPublicKey};

    fn read(part: &Value) -> Vec<u8> {
        URL.decode(part.as_str().unwrap()).unwrap()
    }

    #[test]
    fn a_request_is_signed_as_a_server_expects_it() {
        let mut a = Account::new(&new_key().unwrap()).unwrap();
        for known in [false, true] {
            a.address = known.then(|| "https://ca/1".to_owned());
            let all: Value =
                serde_json::from_str(&a.sign("https://ca/x", "n1", Some(&json!({}))).unwrap())
                    .unwrap();
            let head: Value = serde_json::from_slice(&read(&all["protected"])).unwrap();
            assert_eq!(
                (&head["alg"], &head["nonce"], &head["url"]),
                (&json!("ES384"), &json!("n1"), &json!("https://ca/x"))
            );
            // Exactly one of the two: RFC 8555, 6.2.
            assert_eq!(
                (head["kid"].is_string(), head["jwk"].is_object()),
                (known, !known)
            );
            assert_eq!(read(&all["payload"]), b"{}");
            let text = format!(
                "{}.{}",
                all["protected"].as_str().unwrap(),
                all["payload"].as_str().unwrap()
            );
            UnparsedPublicKey::new(&ECDSA_P384_SHA384_FIXED, a.key.public_key().as_ref())
                .verify(text.as_bytes(), &read(&all["signature"]))
                .unwrap();
        }
        let only_reads = a.sign("https://ca/x", "n", None).unwrap();
        assert!(only_reads.contains("\"payload\":\"\""));
    }

    #[test]
    fn the_sum_of_the_key_has_the_order_of_the_alphabet() {
        let a = Account::new(&new_key().unwrap()).unwrap();
        let text = a.public().to_string();
        let places = [
            "{\"crv\":\"P-384\"",
            ",\"kty\":\"EC\"",
            ",\"x\":\"",
            ",\"y\":\"",
        ];
        let places = places.map(|p| text.find(p).unwrap());
        assert!(places.is_sorted() && !text.contains(' '));
        let proof = a.proof("abc");
        assert_eq!((&proof[..4], proof.len()), ("abc.", 4 + 43));
    }

    /// HMAC with SHA-256 and this head and key: RFC 7515, A.1 has the same way of making it.
    #[test]
    fn an_account_can_belong_to_one_of_the_owner() {
        let a = Account::new(&new_key().unwrap()).unwrap();
        let key = "zWNDZM6eQGHWpSRTPal5eIUYFTu7EajVIoguysqZ9wG44nMEtx3MUAsUDkMTQ12W";
        let b = a.bind("https://ca/new", "kid-1", key).unwrap();
        let head: Value = serde_json::from_slice(&read(&b["protected"])).unwrap();
        assert_eq!(
            head,
            json!({ "alg": "HS256", "kid": "kid-1", "url": "https://ca/new" })
        );
        assert_eq!(read(&b["payload"]), a.public().to_string().as_bytes());
        let text = format!(
            "{}.{}",
            b["protected"].as_str().unwrap(),
            b["payload"].as_str().unwrap()
        );
        let mac = hmac::Key::new(hmac::HMAC_SHA256, &URL.decode(key).unwrap());
        hmac::verify(&mac, text.as_bytes(), &read(&b["signature"])).unwrap();
        assert!(is_mac_key("YWJj") && is_mac_key("YWI=") && is_mac_key("-_-_"));
        for bad in ["", "=", "a b", "+/+/", "\u{e9}"] {
            assert!(!is_mac_key(bad), "{bad}");
        }
    }
}
