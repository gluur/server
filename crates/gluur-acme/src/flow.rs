//! The way to a certificate, step by step.

use std::io::{BufRead, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use ring::digest;
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use serde_json::{Value, json};

use crate::http::{Answer, Http};
use crate::jws::Account;
use crate::place::Address;
use crate::{
    DAY, Done, Job, Problem, READY, Way, What, Why, Wish, Word, hear, is_name, say, tls, unpack,
};

/// For everything together. The server looks at the device in this time, perhaps several times.
pub const ALL: Duration = Duration::from_secs(240);
/// From one look at an order to the next, when the server does not say it.
const SOON: Duration = Duration::from_secs(1);
/// Longer than this the connection must not be quiet: many servers close it then.
const QUIET: u64 = 8;
/// So often a server may say that the number of a request is used up.
const NONCES: usize = 4;
/// Many servers have their root there. step-ca does.
const ROOTS: &str = "/roots.pem";
/// The least time to the next question when to renew, and the time when the server does not say it.
const AGAIN: (u64, u64) = (3600, 6 * 3600);

/// Does one job. The result of it, or what went wrong, goes to the web role. `connected` runs as soon as there is a connection: from then on this
/// process needs no other one.
pub fn run(
    from: &mut impl BufRead,
    to: &mut impl Write,
    way: &Way,
    connected: impl FnOnce() -> std::io::Result<()>,
) {
    let Ok(job) = hear::<Job>(from) else {
        return;
    };
    let result = work(&job, from, to, way, connected);
    // The web role may be gone.
    let _ = say(to, &result.unwrap_or_else(Problem::word));
}

fn work(
    job: &Job,
    from: &mut impl BufRead,
    to: &mut impl Write,
    way: &Way,
    connected: impl FnOnce() -> std::io::Result<()>,
) -> Done<Word> {
    let bad = || Problem::new(Why::Name, "the address of the server is not right");
    let address = Address::read(&job.address).ok_or_else(bad)?;
    let tcp = way.connect(&address)?;
    connected().map_err(|e| Problem::new(Why::Site, e))?;
    let end = Instant::now() + ALL;
    match (&job.root, &job.what) {
        (None, What::Root) => root(tcp, &address, end),
        (Some(r), what) => {
            let tls = tls::open(tcp, &address, unpack(r)?)?;
            let mut http = Http::new(tls, &address, end);
            match what {
                What::Certificate(wish) => certificate(&mut http, &address, wish, end, |w| {
                    say(to, w)?;
                    let mut line = String::new();
                    from.take(READY.len() as u64).read_line(&mut line)?;
                    Ok(line == READY)
                }),
                What::When(id) => when(&mut http, &address, id),
                What::Root => Err(bad()),
            }
        }
        (None, _) => Err(Problem::new(Why::Root, "there is no root certificate")),
    }
}

/// Finds the root of the server among what it shows and what it has to download.
fn root(tcp: TcpStream, address: &Address, end: Instant) -> Done<Word> {
    let (tls, chain) = tls::look(tcp, address)?;
    let mut found = chain.clone();
    // Without an answer to this there may still be one in the chain.
    if let Ok(a) = Http::new(tls, address, end).ask(ROOTS, false, None)
        && a.status == 200
    {
        found.extend(
            CertificateDer::pem_slice_iter(&a.body)
                .filter_map(Result::ok)
                .take(10),
        );
    }
    for c in &found {
        if tls::fits(c, &chain, address)? {
            return Ok(Word::Root(BASE64_STANDARD.encode(c)));
        }
    }
    Err(Problem::new(
        Why::Root,
        "the server does not show its root certificate",
    ))
}

/// The addresses in the directory: RFC 8555, 7.1.1.
struct Directory(Value);

impl Directory {
    fn get(http: &mut Http<impl Read + Write>, address: &Address) -> Done<Self> {
        let a = http.ask(&address.path, false, None)?;
        if a.status != 200 {
            return Err(refusal(&a));
        }
        let all = object(&a)?;
        // Another page of the same site is no directory.
        if !all["newOrder"].is_string() {
            return Err(Problem::strange(
                "this is not the directory of an ACME server",
            ));
        }
        Ok(Directory(all))
    }

    fn url(&self, name: &str) -> Done<&str> {
        let url = self.0[name].as_str();
        url.ok_or_else(|| Problem::strange(&format!("no address for {name}")))
    }
}

fn object(a: &Answer) -> Done<Value> {
    let v: Value = serde_json::from_slice(&a.body).map_err(|_| Problem::strange("no JSON"))?;
    v.is_object()
        .then_some(v)
        .ok_or_else(|| Problem::strange("no JSON"))
}

/// What the server says about its refusal: RFC 8555, 6.7.
fn refusal(a: &Answer) -> Problem {
    let v: Value = serde_json::from_slice(&a.body).unwrap_or_default();
    let mut problem = reason(&v);
    if problem.text.is_empty() {
        problem = Problem::new(problem.why, format_args!("status {}", a.status));
    }
    if a.status == 429 {
        problem.why = Why::Limit;
    }
    problem.wait = a.again.unwrap_or_default().min(DAY);
    problem
}

/// The kind of an error, without the part that is always the same.
fn kind(v: &Value) -> &str {
    let kind = v["type"].as_str().unwrap_or_default();
    kind.strip_prefix("urn:ietf:params:acme:error:")
        .unwrap_or_default()
}

fn reason(v: &Value) -> Problem {
    let why = match kind(v) {
        "externalAccountRequired" => Why::Outside,
        "userActionRequired" => Why::Terms,
        "invalidContact" | "unsupportedContact" => Why::Contact,
        "rejectedIdentifier" | "unsupportedIdentifier" | "caa" => Why::Names,
        "unauthorized" | "connection" | "dns" | "tls" | "incorrectResponse" => Why::Proof,
        "rateLimited" => Why::Limit,
        _ => Why::Refused,
    };
    Problem::new(why, v["detail"].as_str().unwrap_or_default())
}

struct Client<'a, S> {
    http: &'a mut Http<S>,
    address: &'a Address,
    account: Account,
    nonce: Option<String>,
    new_nonce: String,
    end: Instant,
}

impl<S: Read + Write> Client<'_, S> {
    fn path(&self, url: &str) -> Done<String> {
        self.address
            .same(url)
            .ok_or_else(|| Problem::strange("it leads to another server"))
    }

    fn fresh(&mut self) -> Done<()> {
        let path = self.path(&self.new_nonce)?;
        let a = self.http.ask(&path, true, None)?;
        self.note(&a);
        Ok(())
    }

    fn note(&mut self, a: &Answer) {
        // It goes into a request, so it may have only the letters that it should have.
        let letter = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'_';
        let good = |n: &&String| (1..=512).contains(&n.len()) && n.bytes().all(letter);
        self.nonce = a.nonce.as_ref().filter(good).cloned();
    }

    /// A signed request. `None` as the content only reads.
    fn post(&mut self, url: &str, content: Option<&Value>) -> Done<Answer> {
        let path = self.path(url)?;
        for _ in 0..NONCES {
            if self.nonce.is_none() {
                self.fresh()?;
            }
            let nonce = self.nonce.take();
            let nonce = nonce.ok_or_else(|| Problem::strange("no number for a request"))?;
            let text = self.account.sign(url, &nonce, content)?;
            let a = self.http.ask(&path, false, Some(&text))?;
            self.note(&a);
            if (200..300).contains(&a.status) {
                return Ok(a);
            }
            let v: Value = serde_json::from_slice(&a.body).unwrap_or_default();
            if kind(&v) != "badNonce" {
                return Err(refusal(&a));
            }
        }
        Err(Problem::strange("no number for a request is good enough"))
    }

    /// Waits as long as the server wants it, and keeps the connection open.
    fn wait(&mut self, a: &Answer) -> Done<()> {
        let mut left = a
            .again
            .map_or(SOON, |s| Duration::from_secs(s.clamp(1, 60)));
        while !left.is_zero() {
            let part = left.min(Duration::from_secs(QUIET));
            if Instant::now() + part >= self.end {
                return Err(Problem::new(Why::Cut, "the server takes too long"));
            }
            std::thread::sleep(part);
            left -= part;
            if !left.is_zero() {
                self.fresh()?;
            }
        }
        Ok(())
    }

    /// Reads this until it is no longer in one of these states.
    fn until(&mut self, url: &str, waits: &[&str]) -> Done<Value> {
        loop {
            let a = self.post(url, None)?;
            let v = object(&a)?;
            if !v["status"].as_str().is_some_and(|s| waits.contains(&s)) {
                return Ok(v);
            }
            self.wait(&a)?;
        }
    }

    /// RFC 8555, 7.3. A server that knows the key already gives the account that is there.
    fn log_in(&mut self, directory: &Directory, wish: &Wish) -> Done<()> {
        let url = directory.url("newAccount")?;
        let meta = &directory.0["meta"];
        let mut content = json!({});
        if meta["termsOfService"].is_string() {
            if !wish.terms {
                let terms = meta["termsOfService"].as_str().unwrap_or_default();
                return Err(Problem::new(Why::Terms, terms));
            }
            content["termsOfServiceAgreed"] = json!(true);
        }
        if !wish.contact.is_empty() {
            content["contact"] = json!([format!("mailto:{}", wish.contact)]);
        }
        match &wish.outside {
            Some((id, key)) => {
                content["externalAccountBinding"] = self.account.bind(url, id, key)?;
            }
            None if meta["externalAccountRequired"] == json!(true) => {
                return Err(Problem::new(Why::Outside, ""));
            }
            None => {}
        }
        let a = self.post(url, Some(&content))?;
        let address = a.location.ok_or_else(|| Problem::strange("no account"))?;
        self.path(&address)?;
        self.account.address = Some(address);
        Ok(())
    }

    /// Shows the server that this name leads to the device.
    fn prove(
        &mut self,
        url: &str,
        ready: &mut impl FnMut(&Word) -> std::io::Result<bool>,
    ) -> Done<()> {
        let a = self.post(url, None)?;
        let v = object(&a)?;
        let state = v["status"].as_str().unwrap_or_default();
        if state == "valid" {
            return Ok(());
        }
        let name = v["identifier"]["value"].as_str().unwrap_or_default();
        let name = name.to_ascii_lowercase();
        if state != "pending" || !is_name(&name) {
            return Err(Problem::strange("the state of a name"));
        }
        let mut all = v["challenges"].as_array().into_iter().flatten();
        let one = all.find(|c| c["type"] == "tls-alpn-01");
        let one = one.ok_or_else(|| {
            Problem::new(Why::Kind, "the server does not offer the proof TLS-ALPN-01")
        })?;
        let token = one["token"].as_str().unwrap_or_default();
        let letter = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'_';
        if !(1..=512).contains(&token.len()) || !token.bytes().all(letter) {
            return Err(Problem::strange("the word for the proof"));
        }
        let to = one["url"].as_str().unwrap_or_default().to_owned();
        let sum = digest::digest(&digest::SHA256, self.account.proof(token).as_bytes());
        let sum = BASE64_STANDARD.encode(sum);
        let gone = || Problem::new(Why::Cut, "nobody waits for the certificate any more");
        if !ready(&Word::Proof { name, sum }).unwrap_or(false) {
            return Err(gone());
        }
        self.post(&to, Some(&json!({})))?;
        let v = loop {
            let a = self.post(url, None)?;
            let v = object(&a)?;
            let open = ["pending", "processing"].iter().any(|s| v["status"] == *s);
            if !open || gave_up(&v) {
                break v;
            }
            self.wait(&a)?;
        };
        if v["status"] == "valid" {
            return Ok(());
        }
        let all = v["challenges"].as_array().into_iter().flatten();
        let error = all.map(|c| &c["error"]).find(|e| e.is_object());
        let mut problem = reason(error.unwrap_or(&Value::Null));
        // It is this step that failed, whatever word the server has for it.
        if problem.why != Why::Limit {
            problem.why = Why::Proof;
        }
        Err(problem)
    }
}

/// Whether the server looked, saw nothing good, and now waits for us to ask again. step-ca does this and leaves everything open. A server that goes
/// on looking by itself says `processing` (RFC 8555, 8.2).
fn gave_up(v: &Value) -> bool {
    let mut all = v["challenges"].as_array().into_iter().flatten();
    all.any(|c| c["status"] == "pending" && c["error"].is_object())
}

fn certificate<S: Read + Write>(
    http: &mut Http<S>,
    address: &Address,
    wish: &Wish,
    end: Instant,
    mut ready: impl FnMut(&Word) -> std::io::Result<bool>,
) -> Done<Word> {
    let directory = Directory::get(http, address)?;
    let mut client = Client {
        http,
        address,
        account: Account::new(&unpack(&wish.key)?)?,
        nonce: None,
        new_nonce: directory.url("newNonce")?.to_owned(),
        end,
    };
    client.log_in(&directory, wish)?;

    let names = wish.names.iter().map(|n| {
        let kind = match n.parse::<std::net::IpAddr>() {
            Ok(_) => "ip",
            Err(_) => "dns",
        };
        json!({ "type": kind, "value": n })
    });
    let content = json!({ "identifiers": names.collect::<Vec<_>>() });
    let a = client.post(directory.url("newOrder")?, Some(&content))?;
    let place = a.location.clone();
    let place = place.ok_or_else(|| Problem::strange("no address of the order"))?;
    let order = object(&a)?;
    let proofs = order["authorizations"].as_array();
    let proofs = proofs.filter(|p| p.len() <= wish.names.len());
    for p in proofs.ok_or_else(|| Problem::strange("the list of names"))? {
        client.prove(p.as_str().unwrap_or_default(), &mut ready)?;
    }
    let order = client.until(&place, &["pending"])?;
    let mut state = order["status"].as_str().unwrap_or_default().to_owned();
    let mut order = order;
    if state == "ready" {
        // The same text, only with other letters for two of the 64.
        let request = unpack(&wish.request)?;
        let request = base64::prelude::BASE64_URL_SAFE_NO_PAD.encode(request);
        let finalize = order["finalize"].as_str().unwrap_or_default();
        let a = client.post(finalize, Some(&json!({ "csr": request })))?;
        order = object(&a)?;
        if order["status"] == "processing" {
            client.wait(&a)?;
            order = client.until(&place, &["processing", "ready"])?;
        }
        state = order["status"].as_str().unwrap_or_default().to_owned();
    }
    if state != "valid" {
        return Err(match &order["error"] {
            e if e.is_object() => reason(e),
            _ => Problem::new(Why::Refused, "the order did not work"),
        });
    }
    let from = order["certificate"].as_str().unwrap_or_default();
    let chain = client.post(from, None)?.body;
    let chain = String::from_utf8(chain).map_err(|_| Problem::strange("no certificate"))?;
    let when = directory.0["renewalInfo"].is_string();
    Ok(Word::Certificate { chain, when })
}

/// RFC 9773.
fn when(http: &mut Http<impl Read + Write>, address: &Address, id: &str) -> Done<Word> {
    let directory = Directory::get(http, address)?;
    let base = directory.url("renewalInfo")?.trim_end_matches('/');
    let path = address.same(&format!("{base}/{id}"));
    let path = path.ok_or_else(|| Problem::strange("it leads to another server"))?;
    let a = http.ask(&path, false, None)?;
    if a.status != 200 {
        return Err(refusal(&a));
    }
    let v = object(&a)?;
    let time = |name: &str| seconds(v["suggestedWindow"][name].as_str()?);
    let window = time("start").zip(time("end")).filter(|(s, e)| s <= e);
    let (from, until) = window.ok_or_else(|| Problem::strange("the time to renew"))?;
    let again = a.again.unwrap_or(AGAIN.1).clamp(AGAIN.0, DAY);
    Ok(Word::When { from, until, again })
}

/// RFC 3339, in seconds since 1970. Parts of a second do not count.
fn seconds(text: &str) -> Option<u64> {
    use x509_cert::der::DateTime;
    let part = |r: std::ops::Range<usize>| -> Option<u16> {
        let p = text.get(r)?;
        p.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| p.parse().ok())?
    };
    let signs = [(4, '-'), (7, '-'), (13, ':'), (16, ':')];
    let good = signs
        .iter()
        .all(|(at, sign)| text.get(*at..).is_some_and(|t| t.starts_with(*sign)));
    let good = good && matches!(text.as_bytes().get(10), Some(b'T' | b't' | b' '));
    let day = [
        part(5..7)?,
        part(8..10)?,
        part(11..13)?,
        part(14..16)?,
        part(17..19)?,
    ];
    let [month, day, hour, minute, second] = day.map(|p| p as u8);
    // One second more now and then does not matter here.
    let time = DateTime::new(part(0..4)?, month, day, hour, minute, second.min(59)).ok()?;
    let rest = text
        .get(19..)?
        .trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    let apart = match rest {
        "Z" | "z" => 0,
        zone => {
            let (hours, minutes) = zone.get(1..)?.split_once(':')?;
            let number = |t: &str| t.parse::<i64>().ok().filter(|_| t.len() == 2);
            let apart = number(hours)? * 3600 + number(minutes)? * 60;
            match zone.as_bytes()[0] {
                b'+' => apart,
                b'-' => -apart,
                _ => return None,
            }
        }
    };
    let time = time.unix_duration().as_secs();
    time.checked_add_signed(-apart).filter(|_| good)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_of_the_server() {
        for (text, time) in [
            ("2025-01-02T04:00:00Z", 1_735_790_400),
            ("2025-01-02T04:00:00.123456789Z", 1_735_790_400),
            ("2025-01-02T05:30:00+01:30", 1_735_790_400),
            ("2025-01-01T23:00:00-05:00", 1_735_790_400),
            ("1970-01-01T00:00:00Z", 0),
        ] {
            assert_eq!(seconds(text), Some(time), "{text}");
        }
        for bad in [
            "",
            "2025-01-02",
            "2025-01-02T04:00:00",
            "2025-13-02T04:00:00Z",
            "2025-01-02T04:00:00X",
            "2025-01-02T04:00:00+1:00",
            "2025-01-02X04:00:00Z",
            "+025-01-02T04:00:00Z",
            "2025/01/02T04:00:00Z",
            "1970-01-01T00:00:00+01:00",
            "\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}",
        ] {
            assert_eq!(seconds(bad), None, "{bad}");
        }
    }

    #[test]
    fn each_refusal_has_its_word() {
        let say = |status, kind: &str| {
            let body =
                json!({ "type": format!("urn:ietf:params:acme:error:{kind}"), "detail": "a\nb" });
            refusal(&Answer {
                status,
                again: Some(9),
                body: body.to_string().into_bytes(),
                ..Answer::default()
            })
        };
        for (status, kind, why) in [
            (403, "unauthorized", Why::Proof),
            (400, "rejectedIdentifier", Why::Names),
            (403, "externalAccountRequired", Why::Outside),
            (403, "userActionRequired", Why::Terms),
            (400, "invalidContact", Why::Contact),
            (429, "rateLimited", Why::Limit),
            (429, "", Why::Limit),
            (500, "serverInternal", Why::Refused),
        ] {
            let p = say(status, kind);
            assert_eq!((p.why, &p.text[..], p.wait), (why, "a b", 9), "{kind}");
        }
        for (again, wait) in [(DAY - 1, DAY - 1), (315_360_000, DAY), (u64::MAX, DAY)] {
            let p = refusal(&Answer {
                status: 429,
                again: Some(again),
                ..Answer::default()
            });
            assert_eq!(p.wait, wait);
        }
        let bare = refusal(&Answer {
            status: 502,
            body: b"<html>".to_vec(),
            ..Answer::default()
        });
        assert_eq!((bare.why, &bare.text[..]), (Why::Refused, "status 502"));
    }
}
