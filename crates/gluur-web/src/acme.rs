//! The certificate from an ACME server that the owner has, and the next one before it ends. See notes/acme.md.
//!
//! This role cannot make connections. It says what it wants, and another role that exists just for that talks to the server. The key of the
//! certificate is made here and stays here: the other role gets only the request that is signed with it.

use std::io;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::prelude::{BASE64_STANDARD, BASE64_URL_SAFE_NO_PAD};
use gluur_acme::{Address, DAY, Job, LINE, NAMES, READY, What, Wish, Word, is_mac_key, is_name};
use gluur_core::clock::Step;
use gluur_core::handoff::{self, FromWeb};
use gluur_core::hostname::Hostname;
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, watch};
use tokio::time::{Instant, sleep, timeout};
use x509_cert::der::Decode;
use x509_cert::ext::pkix::AuthorityKeyIdentifier;

use crate::App;
use crate::cert::{self, Certificate, Proof};
use crate::files;

const FILE: &str = "acme.toml";
/// So long the starting process may take to give us the role.
const LINK: Duration = Duration::from_secs(20);
/// The role gives up earlier.
const LAST: Duration = Duration::from_secs(320);
/// The most hours between two tries.
const LONGEST: u32 = 6;
/// The longest contact address and the longest number of an account.
const CONTACT: usize = 200;
const OUTSIDE: usize = 500;
/// The clocks of the server and of the device can differ a bit.
const APART: u64 = 300;
/// Before this moment, the day on which this was written, no clock is right.
const WRITTEN: u64 = 1_798_502_400;

/// What the owner wants, and the certificate that came of it. All in one file, so that a power cut cannot leave parts that do not fit.
#[derive(Clone, Serialize, Deserialize)]
struct Stored {
    address: String,
    /// DER in base64. The server is trusted because of this one, and nothing else is.
    root: String,
    names: Vec<String>,
    contact: String,
    /// The number and the key that the server gave the owner for the account, or nothing.
    outside: Vec<String>,
    terms: bool,
    /// The key of our account there, PKCS #8 in base64.
    account: String,
    /// The server can say when to renew.
    when: bool,
    /// The key and the chain, in PEM form.
    certificate: String,
}

fn read(folder: &Path) -> Option<Stored> {
    let text = match std::fs::read(folder.join(FILE)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
        r => r.map_err(|e| e.to_string()),
    };
    let stored = text.and_then(|t| toml::from_slice(&t).map_err(|e| e.message().to_owned()));
    stored
        .map_err(|e| crate::log(&format!("{FILE} does not work: {e}")))
        .ok()
}

/// The certificate that is there from an earlier run.
pub fn certificate(folder: &Path) -> Option<String> {
    read(folder).map(|s| s.certificate)
}

pub fn forget(folder: &Path) -> io::Result<()> {
    files::remove(&folder.join(FILE))
}

/// Why there is no certificate. The words are those of [`gluur_acme::Why`] and these: `now` (the clock of the device is wrong), `fit` (another certificate than
/// the one that we want), `storage` and `inside` (something in the device).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Problem {
    why: String,
    text: String,
    wait: Duration,
}

impl Problem {
    fn new(why: &str, text: impl std::fmt::Display) -> Self {
        Problem {
            why: why.to_owned(),
            text: text.to_string(),
            wait: Duration::ZERO,
        }
    }

    fn show(&self) -> Value {
        json!({ "why": self.why, "text": self.text })
    }
}

/// The other role looks at the wait too. But it talks to the server, so this one does not rely on it.
fn refused(why: &str, text: impl std::fmt::Display, wait: u64) -> Problem {
    Problem {
        wait: Duration::from_secs(wait.min(DAY)),
        ..Problem::new(why, text)
    }
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.why, self.text)
    }
}

#[derive(Default)]
struct Now {
    stored: Option<Stored>,
    /// What a person started goes on.
    busy: bool,
    /// How that ended.
    tried: Option<Result<(), Problem>>,
    /// Why there is no next certificate yet, how often that was so, and when to try again.
    failed: Option<Problem>,
    fails: u32,
    next: Option<Instant>,
    /// The moment that the server chose for the next one, and when to ask it again.
    chosen: Option<u64>,
    ask: Option<Instant>,
    /// Not earlier than this, whatever the server says and however short the certificate lives.
    earliest: Option<Instant>,
}

pub struct Acme {
    folder: PathBuf,
    hour: Duration,
    control: Arc<UnixStream>,
    now: Mutex<Now>,
    /// Counts what persons decide. Work that began before the last one does not count any more, and ends.
    turn: watch::Sender<u64>,
    links: mpsc::Sender<UnixStream>,
    /// Only one job at a time.
    jobs: tokio::sync::Mutex<mpsc::Receiver<UnixStream>>,
}

/// What a person typed.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Form {
    address: String,
    names: Vec<String>,
    contact: String,
    /// The number and the key of an account that the owner has there.
    outside: Option<(String, String)>,
    /// PEM. Without it the answer is the one that the server has, and nothing else happens.
    root: Option<String>,
    terms: bool,
    pub password: String,
}

/// A form without mistakes.
pub struct Plan {
    address: String,
    names: Vec<String>,
    contact: String,
    outside: Vec<String>,
    root: Option<String>,
    terms: bool,
}

impl Form {
    /// The word says which part is wrong.
    pub fn check(self) -> Result<Plan, &'static str> {
        let address = self.address.trim();
        Address::read(address).ok_or("acme-address")?;
        let mut names: Vec<String> = Vec::new();
        for n in &self.names {
            // Every address in one form only, so that it can be compared.
            let n = n.trim().to_ascii_lowercase();
            let n = n.parse::<IpAddr>().map_or(n, |ip| ip.to_string());
            if !is_name(&n) {
                return Err("acme-names");
            }
            if !names.contains(&n) {
                names.push(n);
            }
        }
        if !(1..=NAMES).contains(&names.len()) {
            return Err("acme-names");
        }
        let contact = self.contact.trim();
        // More is not for us to know. But it must stay one address, and nothing else.
        let plain = |b: u8| b.is_ascii_graphic() && !b",;?<>\"\\".contains(&b);
        let good = contact.is_empty()
            || contact.len() <= CONTACT
                && contact.bytes().all(plain)
                && contact
                    .split_once('@')
                    .is_some_and(|(a, b)| !a.is_empty() && !b.is_empty() && !b.contains('@'));
        if !good {
            return Err("acme-contact");
        }
        let outside = match self.outside {
            None => Vec::new(),
            Some((id, key)) => {
                let (id, key) = (id.trim().to_owned(), key.trim().to_owned());
                let good = [&id, &key].map(|t| (1..=OUTSIDE).contains(&t.len()));
                if good != [true; 2] || id.contains(char::is_control) || !is_mac_key(&key) {
                    return Err("acme-key");
                }
                vec![id, key]
            }
        };
        let root = match &self.root {
            None => None,
            Some(text) => {
                let all: Result<Vec<_>, _> =
                    CertificateDer::pem_slice_iter(text.as_bytes()).collect();
                match all.as_deref() {
                    Ok([one]) if x509_cert::Certificate::from_der(one).is_ok() => {
                        Some(BASE64_STANDARD.encode(one))
                    }
                    _ => return Err("acme-root"),
                }
            }
        };
        Ok(Plan {
            address: address.to_owned(),
            names,
            contact: contact.to_owned(),
            outside,
            root,
            terms: self.terms,
        })
    }
}

impl Plan {
    pub fn has_root(&self) -> bool {
        self.root.is_some()
    }

    pub fn text(&self) -> String {
        format!("for {} at {}", self.names.join(", "), self.address)
    }
}

fn clock() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0, |d| d.as_secs())
}

/// Whether the clock is right enough to look at the dates of certificates.
fn clock_is_right(app: &App) -> bool {
    let time = app.system.state().and_then(|s| s.time);
    // Somebody set it, or the system around us cares for it and does not say how. Then all that we know is that it cannot be earlier.
    time.is_none_or(|t| t.step != Step::Waiting || t.checked.is_some()) && clock() > WRITTEN
}

/// The name of a certificate in RFC 9773, 4.1.
fn renewal_name(certificate: &str) -> Option<String> {
    let first = CertificateDer::from_pem_slice(certificate.as_bytes()).ok()?;
    let c = x509_cert::Certificate::from_der(&first).ok()?;
    let c = c.tbs_certificate();
    let (_, by) = c.get_extension::<AuthorityKeyIdentifier>().ok().flatten()?;
    // As it stands in the certificate: a number with its first bit set has a zero before it.
    let serial = c.serial_number().as_bytes();
    let zero = serial.first().is_some_and(|b| b & 0x80 != 0);
    let serial = [&[0][..usize::from(zero)], serial].concat();
    let name = |b: &[u8]| BASE64_URL_SAFE_NO_PAD.encode(b);
    Some(format!(
        "{}.{}",
        name(by.key_identifier?.as_bytes()),
        name(&serial)
    ))
}

/// When to get the next one: after two thirds of the life, or earlier if the server says so.
fn due(from: u64, until: u64, chosen: Option<u64>) -> u64 {
    let usual = until - until.saturating_sub(from) / 3;
    usual.min(chosen.unwrap_or(u64::MAX))
}

/// A certificate must be valid for so long. A shorter one would end before the next one may come.
fn least(hour: Duration) -> Duration {
    hour / 4 * 3
}

/// The least time from one certificate to the next one that nobody asked for: a sixth of what is left of its life, from half an hour to a day.
/// So neither a server that always says "now" nor a short life wears out the storage, or uses up what persons may try.
fn pause(left: Duration, hour: Duration) -> Duration {
    (left / 6).clamp(hour / 2, hour * 24)
}

impl Acme {
    pub fn load(folder: &Path, hour: Duration, control: Arc<UnixStream>) -> Self {
        let (links, jobs) = mpsc::channel(1);
        Acme {
            folder: folder.to_owned(),
            hour,
            control,
            now: Mutex::new(Now {
                stored: read(folder),
                ..Now::default()
            }),
            turn: watch::Sender::new(0),
            links,
            jobs: tokio::sync::Mutex::new(jobs),
        }
    }

    fn now(&self) -> MutexGuard<'_, Now> {
        self.now.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The connection to the role that we asked for.
    pub fn connected(&self, role: UnixStream) {
        // If nobody waits for it, it ends by itself.
        let _ = self.links.try_send(role);
    }

    /// Whatever goes on does not count any more.
    pub fn stop(&self) {
        self.now().busy = false;
        self.turn.send_modify(|t| *t += 1);
    }

    /// The owner does not want this any more.
    pub fn forget(&self) -> io::Result<()> {
        self.stop();
        forget(&self.folder)?;
        *self.now() = Now::default();
        Ok(())
    }

    /// For the page.
    pub fn show(&self, app: &App) -> Value {
        let naming = app.system.state().map(|s| s.naming).unwrap_or_default();
        let wanted = naming.wanted().map(Hostname::name);
        let suggested = match (&naming.used[..], wanted) {
            ("", None) => "gluur.local".to_owned(),
            ("", Some(n)) => format!("{n}.local"),
            (used, _) => used.to_owned(),
        };
        let now = self.now();
        let mut all = json!({
            "on": now.stored.is_some(),
            "busy": now.busy,
            "suggested": suggested.to_ascii_lowercase(),
            "worked": matches!(now.tried, Some(Ok(()))),
            "problem": now.tried.as_ref().and_then(|t| t.as_ref().err()).map(Problem::show),
        });
        let Some(s) = &now.stored else { return all };
        let root = BASE64_STANDARD.decode(&s.root).unwrap_or_default();
        all["address"] = json!(s.address);
        all["names"] = json!(s.names);
        all["contact"] = json!(s.contact);
        all["terms"] = json!(s.terms);
        // The key never leaves the device again.
        all["outside"] = json!(s.outside.first());
        all["root"] = json!(cert::pem(&root));
        all["fingerprint"] = json!(cert::fingerprint(&root));
        if let Some(about) = cert::about(&s.certificate) {
            let (time, due) = (clock(), due(about.from, about.until, now.chosen));
            let earliest = now
                .earliest
                .map(|e| time + e.saturating_duration_since(Instant::now()).as_secs());
            let due = due.max(earliest.unwrap_or(0)).min(about.until);
            let late = due + about.until.saturating_sub(due) / 2;
            all["until"] = json!(about.until);
            all["due"] = json!(due);
            all["late"] = json!(now.failed.is_some() && time > late);
            all["ended"] = json!(time > about.until);
        }
        all["renewal"] = json!(now.failed.as_ref().map(Problem::show));
        let next = now
            .next
            .map(|n| n.saturating_duration_since(Instant::now()));
        all["again"] = json!(next.filter(|_| now.failed.is_some()).map(|n| n.as_secs()));
        all
    }

    /// The root certificate of the server, which the owner compared. `None` if the server signs with another one than its own.
    pub fn trusted(&self) -> Option<Vec<u8>> {
        let now = self.now();
        let stored = now.stored.as_ref()?;
        let root = BASE64_STANDARD.decode(&stored.root).ok()?;
        cert::leads_to(&stored.certificate, &root).then_some(root)
    }

    /// Gives one job to the role and helps it with the proofs, until it is done or a person decides something else.
    async fn ask(&self, certificate: &Certificate, job: &Job) -> Result<Word, Problem> {
        let mut turn = self.turn.subscribe();
        let work = async {
            let mut links = self.jobs.lock().await;
            // Whatever is still there belongs to an older job.
            while links.try_recv().is_ok() {}
            let inside = |e: io::Error| Problem::new("inside", e);
            let gone =
                |_| Problem::new("inside", "the part of the program for this does not start");
            handoff::send_from_web(&*self.control, &FromWeb::Acme).map_err(inside)?;
            let role = timeout(LINK, links.recv()).await.map_err(gone)?;
            let role = role.ok_or_else(|| Problem::new("inside", "the server ends"))?;
            timeout(LAST, talk(role, certificate, job))
                .await
                .map_err(|_| Problem::new("cut", "it takes too long"))?
                .map_err(inside)
        };
        let result = tokio::select! {
            r = work => r,
            _ = turn.changed() => Err(Problem::new("inside", "somebody stopped it")),
        };
        certificate.prove(None);
        match result? {
            Word::Problem { why, text, wait } => {
                let why = json!(why);
                Err(refused(why.as_str().unwrap_or_default(), text, wait))
            }
            word => Ok(word),
        }
    }

    /// Which root the server shows. The person must compare it before anything else happens.
    pub async fn root(&self, app: &App, plan: &Plan) -> Value {
        if !clock_is_right(app) {
            return json!({ "problem": Problem::new("now", "").show() });
        }
        let job = Job {
            address: plan.address.clone(),
            root: None,
            what: What::Root,
        };
        match self.ask(&app.certificate, &job).await {
            Ok(Word::Root(root)) => {
                let root = BASE64_STANDARD.decode(root).unwrap_or_default();
                json!({ "root": cert::pem(&root), "fingerprint": cert::fingerprint(&root) })
            }
            Ok(_) => json!({ "problem": Problem::new("inside", "a strange answer").show() }),
            Err(p) => json!({ "problem": p.show() }),
        }
    }

    /// Tries it. Nothing changes until there is a certificate that fits.
    pub fn begin(&self, app: Arc<App>, plan: Plan) {
        self.stop();
        let mut now = self.now();
        (now.busy, now.tried) = (true, None);
        let before = now.stored.as_ref().filter(|s| s.address == plan.address);
        // The page does not know the key from before. With the same account the server needs none.
        let same = plan.outside.is_empty()
            || before.is_some_and(|b| b.outside.first() == plan.outside.first());
        let before = before.filter(|_| same);
        let account = match before {
            Some(b) => Some(b.account.clone()),
            None => gluur_acme::new_key().map(|k| BASE64_STANDARD.encode(k)),
        };
        let outside = match before {
            Some(b) if plan.outside.is_empty() => b.outside.clone(),
            _ => plan.outside,
        };
        drop(now);
        let stored = account.zip(plan.root).map(|(account, root)| Stored {
            address: plan.address,
            root,
            names: plan.names,
            contact: plan.contact,
            outside,
            terms: plan.terms,
            account,
            when: false,
            certificate: String::new(),
        });
        let mine = *self.turn.borrow();
        tokio::spawn(async move {
            let acme = &app.acme;
            let result = match stored {
                None => Err(Problem::new("inside", "no key")),
                Some(_) if !clock_is_right(&app) => Err(Problem::new("now", "")),
                Some(s) => acme.get(&app, s, mine).await,
            };
            if *acme.turn.borrow() != mine {
                return;
            }
            if let Err(p) = &result {
                crate::log(&format!("no certificate from the ACME server: {p}"));
            }
            let mut now = acme.now();
            (now.busy, now.tried) = (false, Some(result));
        });
    }

    /// Gets a certificate and uses it.
    async fn get(&self, app: &App, mut stored: Stored, mine: u64) -> Result<(), Problem> {
        let inside = |e: rcgen::Error| Problem::new("inside", e);
        let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P384_SHA384).map_err(inside)?;
        let mut params = rcgen::CertificateParams::new(stored.names.clone()).map_err(inside)?;
        params.distinguished_name = rcgen::DistinguishedName::new();
        let request = params.serialize_request(&key).map_err(inside)?;
        let job = Job {
            address: stored.address.clone(),
            root: Some(stored.root.clone()),
            what: What::Certificate(Wish {
                names: stored.names.clone(),
                key: stored.account.clone(),
                contact: stored.contact.clone(),
                outside: match &stored.outside[..] {
                    [id, key] => Some((id.clone(), key.clone())),
                    _ => None,
                },
                terms: stored.terms,
                request: BASE64_STANDARD.encode(request.der()),
            }),
        };
        let word = self.ask(&app.certificate, &job).await?;
        let Word::Certificate { chain, when } = word else {
            return Err(Problem::new("inside", "a strange answer"));
        };
        let text = key.serialize_pem() + &chain;
        fits(&text, &stored.names, clock(), least(self.hour))
            .map_err(|e| Problem::new("fit", e))?;
        (stored.certificate, stored.when) = (text, when);
        // From here on there is no other task in between.
        if *self.turn.borrow() != mine {
            return Err(Problem::new("inside", "somebody stopped it"));
        }
        let storage = |e: io::Error| Problem::new("storage", e);
        let file = toml::to_string(&stored).map_err(|e| Problem::new("inside", e))?;
        files::save(&self.folder.join(FILE), file.as_bytes()).map_err(storage)?;
        let used = app.certificate.use_acme(&stored.certificate);
        crate::log(&format!(
            "a new certificate from the ACME server for {}, SHA-256 {}",
            stored.names.join(", "),
            app.certificate.info().0
        ));
        let left = cert::about(&stored.certificate).map_or(0, |a| a.until);
        let left = Duration::from_secs(left.saturating_sub(clock()));
        let mut now = self.now();
        *now = Now {
            earliest: Some(Instant::now() + pause(left, self.hour)),
            stored: Some(stored),
            busy: now.busy,
            tried: now.tried.take(),
            ..Now::default()
        };
        used.map_err(storage)
    }

    /// Does what is due, and says how long there is nothing to do.
    async fn step(&self, app: &App) -> Duration {
        let mine = *self.turn.borrow();
        let (stored, next, chosen, ask, busy, earliest) = {
            let now = self.now();
            (
                now.stored.clone(),
                now.next,
                now.chosen,
                now.ask,
                now.busy,
                now.earliest,
            )
        };
        if busy {
            // What comes of it can be due soon.
            return self.hour / 60;
        }
        let Some(stored) = stored else {
            return self.hour;
        };
        // Without a clock nothing here makes sense. The system sets it in a moment, perhaps.
        if !clock_is_right(app) {
            return self.hour / 60;
        }
        let Some(about) = cert::about(&stored.certificate) else {
            return self.hour;
        };
        let time = clock();
        if time > about.until {
            app.certificate.end_acme();
        }
        let at = Instant::now();
        let mut due = due(about.from, about.until, chosen);
        if stored.when
            && time < due
            && ask.is_none_or(|a| at >= a)
            && let Some(name) = renewal_name(&stored.certificate)
        {
            let job = Job {
                address: stored.address.clone(),
                root: Some(stored.root.clone()),
                what: What::When(name),
            };
            let answer = self.ask(&app.certificate, &job).await;
            if *self.turn.borrow() != mine {
                return Duration::ZERO;
            }
            let mut now = self.now();
            let mut again = self.hour * LONGEST;
            match answer {
                Ok(Word::When {
                    from,
                    until,
                    again: a,
                }) => {
                    let part = u64::from(u32::from_le_bytes(files::random()));
                    let long = until.saturating_sub(from).saturating_mul(part);
                    let chosen = from.saturating_add(long / u64::from(u32::MAX));
                    now.chosen = Some(chosen);
                    due = due.min(chosen);
                    again = again.max(Duration::from_secs(a).min(self.hour * 24));
                }
                // Two thirds of the life count then.
                Err(p) => {
                    crate::log(&format!("the ACME server does not say when to renew: {p}"));
                    again = again.max(p.wait);
                }
                Ok(_) => {}
            }
            now.ask = Some(at + again);
        }
        if time < due {
            // The hour is for clocks that somebody changes meanwhile.
            return self.hour.min(Duration::from_secs(due - time));
        }
        // One that has ended is of no use any more.
        if let Some(e) = earliest.filter(|e| *e > at && time <= about.until) {
            return self.hour.min(e - at);
        }
        if let Some(n) = next.filter(|n| *n > at) {
            return self.hour.min(n - at);
        }
        let result = self.get(app, stored, mine).await;
        if *self.turn.borrow() != mine {
            return Duration::ZERO;
        }
        let mut now = self.now();
        let Err(p) = result else {
            // Perhaps it has so short a life that the next one is due soon.
            return self.hour / 60;
        };
        // A quarter of an hour, and then twice as long each time.
        let pause = self.hour / 4 * (1 << now.fails.min(5));
        let pause = pause.min(self.hour * LONGEST).max(p.wait);
        crate::log(&format!(
            "no next certificate from the ACME server, and again in {} s: {p}",
            pause.as_secs()
        ));
        now.fails += 1;
        now.next = Some(Instant::now() + pause);
        now.failed = Some(p);
        self.hour.min(pause)
    }
}

/// Runs for ever.
pub async fn keep(app: Arc<App>) {
    let acme = &app.acme;
    let mut turn = acme.turn.subscribe();
    // After a start the network and the clock take a moment. And many devices may start at once after a power cut.
    let part = f64::from(u32::from_le_bytes(files::random())) / f64::from(u32::MAX);
    let mut wait = acme.hour / 60 + (acme.hour / 30).mul_f64(part);
    loop {
        tokio::select! {
            () = sleep(wait) => {}
            _ = turn.changed() => {}
        }
        turn.borrow_and_update();
        // Never in a circle, whatever the dates say.
        wait = acme.step(&app).await.max(acme.hour / 360);
    }
}

/// Everything that the role and we say to each other.
async fn talk(role: UnixStream, certificate: &Certificate, job: &Job) -> io::Result<Word> {
    let mut role = BufReader::new(role);
    let mut line = serde_json::to_vec(job)?;
    line.push(b'\n');
    role.write_all(&line).await?;
    loop {
        let mut line = String::new();
        (&mut role).take(LINE).read_line(&mut line).await?;
        if !line.ends_with('\n') {
            return Err(io::Error::other("the part of the program for this ended"));
        }
        match serde_json::from_str(&line)? {
            Word::Proof { name, sum } => {
                let sum = BASE64_STANDARD.decode(sum).map_err(io::Error::other)?;
                certificate.prove(Some(Proof::new(&name, &sum)?));
                role.write_all(READY.as_bytes()).await?;
            }
            word => return Ok(word),
        }
    }
}

/// Whether this certificate is one that we want. The text says why not.
fn fits(text: &str, names: &[String], now: u64, least: Duration) -> Result<(), String> {
    if text.len() > cert::SIZE {
        return Err("it is too large".into());
    }
    let works = cert::settings(text).map_err(|e| format!("it does not work: {e}"));
    works?;
    let about = cert::about(text).ok_or("it cannot be read")?;
    let missing = names.iter().find(|n| {
        let mut all = about.names.iter();
        !all.any(|a| a.eq_ignore_ascii_case(n))
    });
    if let Some(n) = missing {
        return Err(format!("it is not for {n}"));
    }
    if about.from > now + APART || about.until <= now {
        return Err("it is not valid now".into());
    }
    if about.until - now < least.as_secs() {
        return Err(format!(
            "it ends in {} minutes, and this device needs one for {} minutes or longer",
            (about.until - now) / 60,
            least.as_secs() / 60
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form() -> Form {
        Form {
            address: " https://ca.example.org/acme/directory ".into(),
            names: vec!["KVM.local ".into(), "kvm.local".into(), "FD00:0::1".into()],
            contact: "me@example.org".into(),
            outside: None,
            root: None,
            terms: true,
            password: String::new(),
        }
    }

    #[test]
    fn a_form_is_checked_part_by_part() {
        let p = form().check().ok().unwrap();
        assert_eq!(p.names, ["kvm.local", "fd00::1"]);
        assert_eq!(p.address, "https://ca.example.org/acme/directory");
        type Change = fn(&mut Form);
        let bad: [(Change, &str); 14] = [
            (
                |f| f.address = "http://ca.example.org/".into(),
                "acme-address",
            ),
            (|f| f.address = String::new(), "acme-address"),
            (|f| f.names = vec![], "acme-names"),
            (|f| f.names = vec!["*.example.org".into()], "acme-names"),
            (|f| f.names = vec!["a b".into()], "acme-names"),
            (
                |f| f.names = (0..11).map(|n| format!("n{n}")).collect(),
                "acme-names",
            ),
            (|f| f.contact = "me".into(), "acme-contact"),
            (|f| f.contact = "a@b,c@d".into(), "acme-contact"),
            (|f| f.contact = "a@b?cc=c".into(), "acme-contact"),
            (|f| f.outside = Some(("a".into(), "+/".into())), "acme-key"),
            (
                |f| f.outside = Some((" ".into(), "YWJj".into())),
                "acme-key",
            ),
            (|f| f.root = Some("x".into()), "acme-root"),
            (|f| f.root = Some(cert::pem(b"x")), "acme-root"),
            (|f| f.root = Some(String::new()), "acme-root"),
        ];
        for (n, (change, word)) in bad.into_iter().enumerate() {
            let mut f = form();
            change(&mut f);
            assert_eq!(f.check().err(), Some(word), "{n}");
        }
        let mut f = form();
        (f.contact, f.outside) = (String::new(), Some(("a".into(), "YWJj".into())));
        assert_eq!(f.check().ok().unwrap().outside, ["a", "YWJj"]);
    }

    #[test]
    fn the_next_one_is_due_after_two_thirds_or_earlier() {
        assert_eq!(due(1000, 4000, None), 3000);
        assert_eq!(due(1000, 4000, Some(2000)), 2000);
        assert_eq!(due(1000, 4000, Some(3900)), 3000);
        assert_eq!(due(4000, 1000, None), 1000);
    }

    #[test]
    fn a_wait_is_never_longer_than_a_day() {
        for (wait, is) in [(5, 5), (315_360_000, DAY), (u64::MAX, DAY)] {
            assert_eq!(refused("limit", "", wait).wait, Duration::from_secs(is));
        }
    }

    #[test]
    fn the_next_one_does_not_come_too_soon_and_not_too_late() {
        let (hour, day) = (Duration::from_secs(3600), Duration::from_secs(DAY));
        assert_eq!(pause(Duration::ZERO, hour), hour / 2);
        assert_eq!(pause(day, hour), hour * 4);
        assert_eq!(pause(day * 90, hour), day);
        // Even the shortest one that we take lives longer than that.
        assert!(pause(least(hour), hour) < least(hour));
    }

    fn signed(names: &[&str], from: i32, until: i32) -> String {
        let key = rcgen::KeyPair::generate().unwrap();
        let names: Vec<String> = names.iter().map(|n| (*n).to_owned()).collect();
        let mut params = rcgen::CertificateParams::new(names).unwrap();
        params.not_before = rcgen::date_time_ymd(from, 1, 1);
        params.not_after = rcgen::date_time_ymd(until, 1, 1);
        key.serialize_pem() + &params.self_signed(&key).unwrap().pem()
    }

    #[test]
    fn only_the_certificate_that_we_asked_for_counts() {
        let now = rcgen::date_time_ymd(2027, 1, 1).unix_timestamp() as u64;
        let names = ["kvm.local".to_owned(), "192.0.2.7".to_owned()];
        let least = least(Duration::from_secs(3600));
        let good = signed(&["KVM.local", "192.0.2.7", "more"], 2026, 2028);
        assert_eq!(fits(&good, &names, now, least), Ok(()));
        for (text, why) in [
            (signed(&["kvm.local"], 2026, 2028), "not for 192.0.2.7"),
            (signed(&["kvm.local", "192.0.2.7"], 2020, 2021), "not valid"),
            (signed(&["kvm.local", "192.0.2.7"], 2028, 2029), "not valid"),
            (String::new(), "does not work"),
        ] {
            let said = fits(&text, &names, now, least).unwrap_err();
            assert!(said.contains(why), "{said}");
        }
        let end = cert::about(&good).unwrap().until;
        assert_eq!(fits(&good, &names, end - 2700, least), Ok(()));
        let said = fits(&good, &names, end - 2699, least).unwrap_err();
        assert!(said.contains("ends in 44 minutes"), "{said}");
        // The key of another one.
        let cut = good.find("-----BEGIN CERTIFICATE").unwrap();
        let other = signed(&["kvm.local"], 2026, 2028);
        let other = &other[..other.find("-----BEGIN CERTIFICATE").unwrap()];
        assert!(fits(&(other.to_owned() + &good[cut..]), &names, now, least).is_err());
    }

    /// The example of RFC 9773, 4.1.
    #[test]
    fn a_certificate_has_a_name_for_its_renewal() {
        let by = rcgen::KeyPair::generate().unwrap();
        let mut params = rcgen::CertificateParams::new(vec![]).unwrap();
        params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        params.key_identifier_method = rcgen::KeyIdMethod::PreSpecified(vec![
            0x69, 0x88, 0x5b, 0x6b, 0x87, 0x46, 0x40, 0x41, 0xe1, 0xb3, 0x7b, 0x84, 0x7b, 0xa0,
            0xae, 0x2c, 0xde, 0x01, 0xc8, 0xd4,
        ]);
        let by = rcgen::Issuer::new(params, by);
        let key = rcgen::KeyPair::generate().unwrap();
        let mut params = rcgen::CertificateParams::new(vec!["a".into()]).unwrap();
        params.use_authority_key_identifier_extension = true;
        params.serial_number = Some(rcgen::SerialNumber::from_slice(&[0x87, 0x65, 0x43, 0x21]));
        let text = params.signed_by(&key, &by).unwrap().pem();
        assert_eq!(
            renewal_name(&text).as_deref(),
            Some("aYhba4dGQEHhs3uEe6CuLN4ByNQ.AIdlQyE")
        );
        assert_eq!(renewal_name(&signed(&["a"], 2026, 2028)), None);
    }
}
