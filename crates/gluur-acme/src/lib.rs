//! Gets a certificate from an ACME server that the owner has, over one connection. RFC 8555, with the proof of RFC 8737 (TLS-ALPN-01), addresses
//! as names (RFC 8738), and the time for the next one (RFC 9773). See notes/acme.md.
//!
//! The process that does this has no files and no key of a certificate. It gets a [`Job`] from the web role and gives back [`Word`]s, one JSON
//! text in each line. All that the server says is outside data: it has limits, and no address in it can lead to another host.

mod flow;
mod http;
mod jws;
mod place;
mod tls;

use std::fmt;
use std::io::{self, BufRead, Write};

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use gluur_core::names;
use serde::{Deserialize, Serialize};

pub use flow::run;
pub use jws::{is_mac_key, new_key};
pub use place::{Address, is_name, name_in_hello};
pub use tls::Way;

/// So many names one certificate can have here.
pub const NAMES: usize = 10;
/// The longest line in both directions. A chain has some KB, and an answer of the server at most [`http::BODY`].
pub const LINE: u64 = 128 * 1024;
/// The longest text of the server that a person sees.
const TEXT: usize = 300;

/// What the web role wants.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Job {
    /// The address of the directory.
    pub address: String,
    /// The only certificate that this server may be signed with, as DER in base64. Without it the only job is to find it.
    pub root: Option<String>,
    pub what: What,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase", deny_unknown_fields)]
pub enum What {
    /// Which root the server has. Nothing is trusted, and nothing is sent.
    Root,
    Certificate(Wish),
    /// When the certificate with this number (RFC 9773, 4.1) should be renewed.
    When(String),
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wish {
    pub names: Vec<String>,
    /// The key of the account, PKCS #8 in base64.
    pub key: String,
    /// A mail address, or empty.
    pub contact: String,
    /// The number and the key that the server gave the owner (RFC 8555, 7.3.4).
    pub outside: Option<(String, String)>,
    /// The owner accepts the terms of the server, whatever they are.
    pub terms: bool,
    /// The request for the certificate, PKCS #10 in base64. Its key stays with the web role.
    pub request: String,
}

impl fmt::Debug for Wish {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Wish for {:?}", self.names)
    }
}

/// What the web role hears.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase", deny_unknown_fields)]
pub enum Word {
    /// DER in base64.
    Root(String),
    /// The server will look for this SHA-256 sum (in base64) at the device under this name. It goes on when the web role has said [`READY`].
    Proof { name: String, sum: String },
    /// PEM, the own one first. And whether the server says when to renew.
    Certificate { chain: String, when: bool },
    /// In seconds since 1970, and after how many seconds to ask again.
    When { from: u64, until: u64, again: u64 },
    /// It ends here. The text is from the server or from a library.
    Problem {
        why: Why,
        text: String,
        /// The server wants that nobody asks again for so many seconds.
        wait: u64,
    },
}

/// The answer of the web role to [`Word::Proof`].
pub const READY: &str = "ready\n";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Why {
    /// Nobody knows the name of the server, or no name server answers.
    Name,
    /// Nothing answers there.
    Network,
    /// The certificate of the server is not from the root that the owner confirmed, or not for this name.
    Root,
    /// The same, because of its dates.
    Clock,
    /// It is no ACME server, or it says something that we do not understand.
    Site,
    /// The connection ended too early, or it takes too long.
    Cut,
    /// The server wants a key that the owner gets from it, or this one is wrong.
    Outside,
    Terms,
    Contact,
    /// The server gives no certificate for one of these names.
    Names,
    /// The server has no proof of the kind that we can give.
    Kind,
    /// The server did not find the device, or not the right answer there.
    Proof,
    /// Too many tries.
    Limit,
    /// Any other refusal.
    Refused,
}

#[derive(Debug)]
pub struct Problem {
    pub why: Why,
    text: String,
    pub wait: u64,
}

impl Problem {
    pub fn new(why: Why, text: impl fmt::Display) -> Self {
        let text = names::clean(&text.to_string(), TEXT);
        let wait = 0;
        Problem { why, text, wait }
    }

    fn strange(what: &str) -> Self {
        Problem::new(Why::Site, format_args!("a strange answer: {what}"))
    }

    pub fn word(self) -> Word {
        let Problem { why, text, wait } = self;
        Word::Problem { why, text, wait }
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

type Done<T> = Result<T, Problem>;

/// Writes one line.
pub fn say(to: &mut impl Write, what: &impl Serialize) -> io::Result<()> {
    let mut line = serde_json::to_vec(what)?;
    line.push(b'\n');
    to.write_all(&line)
}

/// The next line. An early end is an error.
pub fn hear<T: serde::de::DeserializeOwned>(from: &mut impl BufRead) -> io::Result<T> {
    let mut line = String::new();
    io::Read::take(from, LINE).read_line(&mut line)?;
    if !line.ends_with('\n') {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(serde_json::from_str(&line)?)
}

fn unpack(text: &str) -> Done<Vec<u8>> {
    let bad = |_| Problem::new(Why::Site, "the job is damaged");
    BASE64_STANDARD.decode(text).map_err(bad)
}

/// The longest wait that a server can ask for, in seconds. What it says is not checked by anybody else, and a wait of years is as good as the end.
pub const DAY: u64 = 86_400;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_arrives_whole_or_not_at_all() {
        let word = Word::Problem {
            why: Why::Proof,
            text: "a\nb".into(),
            wait: 5,
        };
        let mut line = Vec::new();
        say(&mut line, &word).unwrap();
        assert_eq!(line.iter().filter(|b| **b == b'\n').count(), 1);
        assert_eq!(hear::<Word>(&mut &line[..]).unwrap(), word);
        assert!(hear::<Word>(&mut &line[..line.len() - 1]).is_err());
        assert!(hear::<Word>(&mut &b"{\"other\":1}\n"[..]).is_err());
        let endless = vec![b' '; LINE as usize + 10];
        assert!(hear::<Word>(&mut &endless[..]).is_err());
    }

    #[test]
    fn nobody_sees_the_keys_of_a_job() {
        let wish = Wish {
            names: vec!["a".into()],
            key: "secret".into(),
            contact: String::new(),
            outside: Some(("id".into(), "secret".into())),
            terms: false,
            request: String::new(),
        };
        assert!(!format!("{:?}", What::Certificate(wish)).contains("secret"));
    }
}
