//! Users with their passwords, login delay and sessions.

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use argon2::{Algorithm, Argon2, Params, Version};
use gluur_core::system::{Change as SystemChange, Mark, RootHash};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::sync::{Semaphore, watch};

use crate::codes::{self, Checked, Codes, Secret};
use crate::files::{self, hex, random, unhex};
use crate::import::Closed;
use crate::known::{Guesses, Known, Whose};
use crate::passkey::{Answer, New, PASSKEYS_MAX, Passkey, Questions, Site};
use crate::rights::{Need, Rights};
use crate::system::root_hash;

pub const PASSWORD_MIN: usize = 10;
pub const PASSWORD_MAX: usize = 256;
/// Letters and digits that are hard to confuse.
const CODE_LETTERS: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";
/// For each user, so that nobody can push out the sessions of somebody else.
const SESSIONS_MAX: usize = 16;
const USERS_MAX: usize = 32;
const NAME_MAX: usize = 32;
/// The name of the first user, if nobody gives another one.
pub const FIRST: &str = "admin";
/// For each user.
const TOKENS_MAX: usize = 16;
/// Ten years. Whoever wants more takes a token that never ends.
const DAYS_MAX: u32 = 3650;
/// So that people and programs that look for lost secrets see what it is.
const TOKEN: &str = "gluur_";
const SESSION_IDLE: Duration = Duration::from_secs(12 * 3600);
const SESSION_AGE: Duration = Duration::from_secs(7 * 24 * 3600);
/// Logins that may wait for their turn. Each check takes much memory and time, so only one runs.
const WAITING_MAX: usize = 4;
/// Of these, for logins from addresses where that user never logged in. One place always stays free for the others.
const STRANGERS_MAX: usize = 3;

/// Why somebody was not let in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Denied {
    /// This board does not have that permission.
    NotHere,
    /// Wrong password or code.
    Wrong,
    /// The password was right, but it also needs a code from the app.
    Code,
    /// That code was not right.
    WrongCode,
    /// It cannot be right, because the clock of the device is wrong.
    Clock,
    /// Too many wrong tries; come back after this time.
    Wait(Duration),
    /// The same, because of many wrong passwords from addresses where this user never logged in.
    Guessed(Duration),
    /// Too many logins at the same moment.
    Busy,
    /// The new password is too short or too long.
    Unfit,
    /// Setup after the setup was done, or a login before it.
    State,
    /// No setup, because the settings on the card did not work.
    Card,
    /// Could not store it.
    Storage,
    /// Passkeys do not work under this address.
    Name,
    /// There are too many passkeys.
    Many,
    /// The user may not do that.
    Rights,
    /// The last administrator must stay one.
    Last,
    /// A name of a user that is empty, too long or has strange characters.
    UserName,
    /// Another user has this name.
    Taken,
    /// There are too many users.
    Users,
    /// There is no such user.
    Gone,
}

/// The cost of a password check. It is stored with the password, so that it can change later.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Cost {
    pub memory_kib: u32,
    pub passes: u32,
}

impl Default for Cost {
    /// The smallest setting that OWASP recommends for Argon2id. To be tuned with the measurements on the card.
    fn default() -> Self {
        Cost {
            memory_kib: 19 * 1024,
            passes: 2,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Stored {
    #[serde(flatten)]
    pub cost: Cost,
    pub salt: String,
    pub hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct User {
    /// Stays the same when the name changes. Passkeys carry it.
    pub id: String,
    pub name: String,
    pub rights: Rights,
    pub enabled: bool,
    pub password: Stored,
    #[serde(default)]
    pub passkeys: Vec<Passkey>,
    /// Then a password alone is not enough. A passkey is, because the phone or the key also asks for a finger or a PIN.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codes: Option<Codes>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tokens: Vec<Token>,
}

/// With this a program can do what its user may do, except managing users.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Token {
    pub id: String,
    pub name: String,
    /// SHA-256. The token is 256 random bits, so that is enough.
    hash: String,
    /// Seconds since 1970.
    created: u64,
    /// `None`: never.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expires: Option<u64>,
}

impl Token {
    /// A clock that is certainly wrong does not make an old token good again.
    fn counts(&self, now: u64) -> bool {
        self.expires
            .is_none_or(|end| (codes::BEFORE_US..end).contains(&now))
    }
}

/// A token as the page shows it.
#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct TokenInfo {
    pub id: String,
    pub name: String,
    pub created: u64,
    pub expires: Option<u64>,
    /// Seconds since it was used. `None`: not since the server started.
    pub used: Option<u64>,
}

/// A token that was used since the server started.
struct Used {
    token: String,
    user: String,
    last: Instant,
    alive: watch::Sender<()>,
}

impl User {
    fn is_administrator(&self) -> bool {
        self.enabled && self.rights == Rights::ALL
    }
}

/// Whose password `root` has.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Root {
    /// The id of the first administrator. It stays when that user is gone, so that nobody takes the place without wanting it.
    pub user: String,
    /// Tells the hash that belongs to the password of that user from others. `None`: there is none yet, so `root` is locked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mark: Option<String>,
}

/// What is in the file, without what is there only for older versions.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct AuthFile {
    pub users: Vec<User>,
    /// Only where the system asked for it. An older version drops it, and then `root` gets no password until the next login.
    #[serde(default)]
    pub root: Option<Root>,
}

/// The file from before there were users. A new file also has these fields, for one administrator: when an update does not work, the version
/// before comes back, and it must be able to read the file. It ignores the users, so only this administrator can log in there.
#[derive(Serialize, Deserialize)]
struct OneOwner {
    password: Stored,
    #[serde(default)]
    passkeys: Vec<Passkey>,
}

impl AuthFile {
    /// Returns also whether it was an old one. A damaged or empty file must not open the setup to everybody, so that is an error.
    pub fn read(text: &str) -> Option<(Self, bool)> {
        let file = toml::from_str::<AuthFile>(text);
        let table: toml::Table = toml::from_str(text).ok()?;
        if !table.contains_key("users") {
            let old: OneOwner = toml::from_str(text).ok()?;
            let owner = User {
                // What the passkeys from that time carry.
                id: "gluur".into(),
                name: FIRST.into(),
                rights: Rights::ALL,
                enabled: true,
                password: old.password,
                passkeys: old.passkeys,
                codes: None,
                tokens: Vec::new(),
            };
            let users = vec![owner];
            return Some((AuthFile { users, root: None }, true));
        }
        let file = file.ok().filter(|f| !f.users.is_empty())?;
        Some((file, false))
    }

    pub fn write(&self) -> Option<String> {
        #[derive(Serialize)]
        struct Both<'a> {
            #[serde(flatten)]
            old: OneOwner,
            #[serde(skip_serializing_if = "Option::is_none")]
            root: &'a Option<Root>,
            users: &'a [User],
        }
        let first = self.users.iter().find(|u| u.is_administrator())?;
        let old = OneOwner {
            password: first.password.clone(),
            passkeys: first.passkeys.clone(),
        };
        let (users, root) = (&self.users, &self.root);
        toml::to_string(&Both { old, root, users }).ok()
    }

    fn user(&self, id: &str) -> Result<&User, Denied> {
        self.users.iter().find(|u| u.id == id).ok_or(Denied::Gone)
    }

    fn user_mut(&mut self, id: &str) -> Result<&mut User, Denied> {
        let mut all = self.users.iter_mut();
        all.find(|u| u.id == id).ok_or(Denied::Gone)
    }

    /// The id of the user with this name.
    pub fn typed_exactly(&self, name: &str) -> Option<String> {
        let name = name.trim().to_lowercase();
        let user = self.users.iter().find(|u| u.name.to_lowercase() == name);
        user.map(|u| u.id.clone())
    }

    /// Whoever typed this name to log in. Without a name it is the only user, if there is just one.
    pub fn typed(&self, name: &str) -> Option<&User> {
        let name = name.trim().to_lowercase();
        match &self.users[..] {
            [one] if name.is_empty() => Some(one),
            all => all.iter().find(|u| u.name.to_lowercase() == name),
        }
    }

    /// A name that is good and that no other user has.
    pub fn name(&self, name: &str, id: Option<&str>) -> Result<String, Denied> {
        let name = name.trim();
        let good = |c: char| c.is_alphanumeric() || " ._-@".contains(c);
        if name.is_empty() || name.chars().count() > NAME_MAX || !name.chars().all(good) {
            return Err(Denied::UserName);
        }
        let same = |u: &&User| u.name.to_lowercase() == name.to_lowercase();
        match self.users.iter().find(same) {
            Some(u) if Some(&u.id[..]) != id => Err(Denied::Taken),
            _ => Ok(name.to_owned()),
        }
    }

    /// The user whose password `root` has. `None` if that one is gone, disabled or no administrator any more.
    fn first(&self) -> Option<&User> {
        let user = self.user(&self.root.as_ref()?.user).ok()?;
        user.is_administrator().then_some(user)
    }

    /// Notes which hash `root` has to get after this user got another password.
    pub fn new_password(&mut self, id: &str, hash: Option<&RootHash>) {
        if let Some(root) = self.root.as_mut().filter(|r| r.user == id) {
            root.mark = hash.map(|h| h.mark().to_string());
        }
    }

    /// The hash that `root` should have.
    fn mark(&self) -> Option<Mark> {
        let root = self.root.as_ref().filter(|_| self.first().is_some())?;
        Mark::new(root.mark.as_ref()?.as_bytes())
    }

    fn administrators(&self) -> usize {
        self.users.iter().filter(|u| u.is_administrator()).count()
    }

    fn passkeys(&self) -> impl Iterator<Item = &Passkey> {
        self.users.iter().flat_map(|u| &u.passkeys)
    }
}

/// For the log, without the password.
impl std::fmt::Display for Change {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = self
            .name
            .as_ref()
            .map(|n| format!("the name {:?}", n.trim()));
        let rights = self.rights.map(|r| match r.complete().names()[..] {
            [] => "no permissions".to_owned(),
            ref all => format!("may {}", all.join(", ")),
        });
        let enabled = self
            .enabled
            .map(|on| if on { "enabled" } else { "disabled" }.to_owned());
        let secret = self.secret.as_ref().map(|_| "a new password".to_owned());
        let codes = self.no_codes.then(|| "no login codes".to_owned());
        let all: Vec<_> = [name, rights, enabled, secret, codes]
            .into_iter()
            .flatten()
            .collect();
        f.write_str(&all.join("; "))
    }
}

/// What somebody changes about a user. What is `None` stays as it is.
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub rights: Option<Rights>,
    #[serde(default)]
    pub enabled: Option<bool>,
    /// A new password for that user.
    #[serde(default)]
    pub secret: Option<String>,
    /// Turns off the login codes of that user, who for example lost the phone.
    #[serde(default)]
    pub no_codes: bool,
}

fn hash(password: &str, salt: &[u8], cost: Cost) -> Option<[u8; 32]> {
    let params = Params::new(cost.memory_kib, cost.passes, 1, Some(32)).ok()?;
    let mut out = [0; 32];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password.as_bytes(), salt, &mut out)
        .ok()?;
    Some(out)
}

impl Stored {
    pub fn new(password: &str, cost: Cost) -> Option<Self> {
        let salt: [u8; 16] = random();
        Some(Stored {
            cost,
            salt: hex(&salt),
            hash: hex(&hash(password, &salt, cost)?),
        })
    }

    pub fn matches(&self, password: &str) -> bool {
        let (Some(salt), Some(want)) = (unhex::<16>(&self.salt), unhex::<32>(&self.hash)) else {
            return false;
        };
        hash(password, &salt, self.cost).is_some_and(|h| h.ct_eq(&want).into())
    }
}

/// Slows down guessing, for each address apart, so that a guesser does not lock out the owner.
#[derive(Default)]
struct Throttle {
    tries: HashMap<IpAddr, Tries>,
}

struct Tries {
    wrong: u32,
    last: Instant,
    /// Whose password it was, if it was always the same user.
    of: Option<String>,
}

/// One home usually has a whole /64 of IPv6 addresses.
pub fn one_home(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => {
            let mut o = v6.octets();
            o[8..].fill(0);
            Ipv6Addr::from(o).into()
        }
        v4 => v4,
    }
}

impl Throttle {
    const FREE: u32 = 3;
    const LONGEST: Duration = Duration::from_secs(300);
    const FORGET: Duration = Duration::from_secs(3600);
    const ADDRESSES: usize = 1024;

    fn delay(wrong: u32) -> Duration {
        match wrong.checked_sub(Self::FREE) {
            None => Duration::ZERO,
            Some(n) => Duration::from_secs(1 << n.min(9)).min(Self::LONGEST),
        }
    }

    fn check(&self, ip: IpAddr, now: Instant) -> Result<(), Denied> {
        let Some(t) = self.tries.get(&one_home(ip)) else {
            return Ok(());
        };
        let end = t.last + Self::delay(t.wrong);
        if now < end {
            Err(Denied::Wait(end - now))
        } else {
            Ok(())
        }
    }

    /// `of`: the user whose password was guessed, if there is one.
    fn wrong(&mut self, ip: IpAddr, of: Option<&str>, now: Instant) {
        self.tries.retain(|_, t| now < t.last + Self::FORGET);
        if self.tries.len() >= Self::ADDRESSES
            && let Some(oldest) = self
                .tries
                .iter()
                .min_by_key(|(_, t)| t.last)
                .map(|(k, _)| *k)
        {
            self.tries.remove(&oldest);
        }
        let t = self.tries.entry(one_home(ip)).or_insert_with(|| Tries {
            wrong: 0,
            last: now,
            of: of.map(str::to_owned),
        });
        t.wrong = t.wrong.saturating_add(1);
        t.last = now;
        if t.of.as_deref() != of {
            t.of = None;
        }
    }

    /// Forgets the wrong tries for this user only. Otherwise a user could log in after every third guess at the password of another one,
    /// and guess for ever.
    fn right(&mut self, ip: IpAddr, of: &str) {
        let key = one_home(ip);
        if self
            .tries
            .get(&key)
            .is_some_and(|t| t.of.as_deref() == Some(of))
        {
            self.tries.remove(&key);
        }
    }
}

struct Session {
    id: String,
    /// The id of the user.
    user: String,
    /// SHA-256 of the cookie, so that the cookie itself is nowhere in memory.
    token: [u8; 32],
    created: Instant,
    seen: Instant,
    address: IpAddr,
    browser: String,
    /// The passkey that opened it.
    passkey: Option<String>,
    /// Dropping this ends everything that runs in the session. It is also replaced when the rights change.
    alive: watch::Sender<()>,
}

/// A session as the page shows it.
#[derive(Debug, Serialize)]
pub struct SessionInfo {
    pub id: String,
    /// Seconds ago. The clock of the device may be wrong, so no times.
    pub created: u64,
    pub seen: u64,
    pub address: String,
    pub browser: String,
    pub current: bool,
}

/// Proof that a request belongs to a session, and what its user may do.
#[derive(Clone)]
pub struct SignedIn {
    pub id: String,
    pub user: String,
    /// For the log: the user, and which token.
    pub name: String,
    /// The name of the user alone.
    pub person: String,
    /// The name of the token, if this is a program.
    pub token: Option<String>,
    pub rights: Rights,
    /// The permissions that this board has at all.
    pub offered: Rights,
    /// Its `changed` fails when the session ends or when the rights change.
    pub alive: watch::Receiver<()>,
}

impl SignedIn {
    pub fn may(&self, need: Need) -> bool {
        need.exists(self.offered) && need.allows(self.rights)
    }

    /// The permissions to show.
    pub fn shown(&self) -> Rights {
        self.rights.only(self.offered)
    }

    /// It may have ended while something took long.
    pub fn still(&self) -> Result<(), Denied> {
        self.alive
            .has_changed()
            .map(|_| ())
            .map_err(|_| Denied::Rights)
    }

    /// Writes down who did something.
    pub fn log(&self, what: &str) {
        crate::log(&format!("{:?} {what}", self.name));
    }
}

/// A user as the page shows it.
#[derive(Debug, Serialize)]
pub struct UserInfo {
    pub id: String,
    pub name: String,
    pub rights: Rights,
    pub enabled: bool,
    pub passkeys: usize,
    /// Needs login codes.
    pub codes: bool,
    pub me: bool,
    /// Whoever asks may change this user.
    pub mine: bool,
}

struct Inner {
    /// What is in the file. `None` before the setup.
    saved: Option<AuthFile>,
    /// For names that nobody has: to check it takes as long as for a real one.
    nobody: Stored,
    sessions: Vec<Session>,
    throttle: Throttle,
    guesses: Guesses,
    known: Known,
    questions: Questions,
    /// Wrong codes, for each user and from everywhere: whoever tries them knows the password already. It does not count for recovery codes, so
    /// this cannot lock out the owner.
    wrong_codes: HashMap<String, Tries>,
    /// Secrets that an app does not know yet.
    new_secrets: Vec<NewSecret>,
    used: Vec<Used>,
    /// For the system, until it has it.
    root: Option<RootHash>,
}

struct NewSecret {
    session: String,
    made: Instant,
    secret: Secret,
}

/// So long somebody can take to put a new secret into the app.
const NEW_SECRET: Duration = Duration::from_secs(15 * 60);

/// What the page shows about the login codes.
#[derive(Debug, Serialize)]
pub struct CodesInfo {
    pub on: bool,
    /// Recovery codes that are left.
    pub recovery: usize,
}

/// A passkey as the page shows it.
#[derive(Debug, Serialize)]
pub struct PasskeyInfo {
    pub id: String,
    pub name: String,
    pub site: String,
}

/// A passkey, for whoever changes the name of the device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PasskeyOf {
    pub user: String,
    /// Only for an own one.
    pub name: Option<String>,
    pub site: String,
}

/// What a question for a passkey is for. The other purpose is a new passkey for one session.
const LOGIN: &str = "login";

pub struct Auth {
    file: PathBuf,
    /// The first administrator's password is the one of `root` too.
    system: bool,
    /// The permissions that this board has. An administrator still has all of them in the file, so that the file means the same on each board.
    offered: Rights,
    root_changes: watch::Sender<()>,
    /// Only matters while there is no user.
    closed: Option<Closed>,
    cost: Cost,
    inner: Mutex<Inner>,
    waiting: Semaphore,
    strangers: Semaphore,
    checking: Semaphore,
}

/// Random letters and digits that are easy to read.
pub fn letters(count: usize) -> String {
    let mut code = String::new();
    while code.len() < count {
        // 31 letters do not divide 256, so skip the values that would make some letters more likely.
        let [b] = random::<1>();
        if usize::from(b) < 256 / CODE_LETTERS.len() * CODE_LETTERS.len() {
            code.push(CODE_LETTERS[usize::from(b) % CODE_LETTERS.len()].into());
        }
    }
    code
}

/// What a person types: small letters, spaces and dashes are fine.
fn tidy(code: &str) -> String {
    code.chars()
        .filter(char::is_ascii_alphanumeric)
        .take(16)
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

fn fit(password: &str) -> Result<(), Denied> {
    let long_enough = password.chars().count() >= PASSWORD_MIN;
    if long_enough && password.len() <= PASSWORD_MAX {
        Ok(())
    } else {
        Err(Denied::Unfit)
    }
}

impl Auth {
    /// `lost`: the storage for the data of the device is missing. Then nobody can say that there was no user.
    pub fn load(
        state: &Path,
        cost: Cost,
        system: bool,
        offered: Rights,
        lost: bool,
    ) -> io::Result<Self> {
        let file = state.join("auth.toml");
        let mut closed = Closed::load(state);
        let (mut saved, old) = match std::fs::read_to_string(&file) {
            Err(e) if e.kind() == io::ErrorKind::NotFound && !lost => (None, false),
            read => match read.ok().and_then(|s| AuthFile::read(&s)) {
                Some((f, old)) => (Some(f), old),
                None => {
                    closed = Some(Closed::Lost);
                    (None, false)
                }
            },
        };
        // The file can come from another board. Nobody becomes an administrator by that.
        for u in saved.iter_mut().flat_map(|f| &mut f.users) {
            if u.rights != Rights::ALL {
                u.rights = u.rights.only(offered);
            }
        }
        // From before this was there, or from an older version that dropped it: whoever did the setup is still at the top.
        let mut new = false;
        if let Some(f) = saved.as_mut().filter(|f| system && f.root.is_none()) {
            let user = f.users.first().filter(|u| u.is_administrator());
            let user = user.map(|u| u.id.clone()).unwrap_or_default();
            f.root = Some(Root { user, mark: None });
            new = true;
        }
        if let Some(f) = saved.as_ref().filter(|_| old || new) {
            let text = f
                .write()
                .ok_or_else(|| io::Error::other("no administrator"))?;
            // It replaces the file in one step. If that fails, the next start does it again.
            match files::save(&file, text.as_bytes()) {
                Ok(()) if old => crate::log(&format!("the owner is now the user {FIRST:?}")),
                Ok(()) => {}
                Err(e) => crate::log(&format!("the new form of auth.toml cannot be stored: {e}")),
            }
        }
        Ok(Auth {
            file,
            system,
            offered,
            root_changes: watch::Sender::new(()),
            closed,
            cost,
            inner: Mutex::new(Inner {
                saved,
                nobody: Stored {
                    cost,
                    salt: hex(&random::<16>()),
                    hash: hex(&random::<32>()),
                },
                sessions: Vec::new(),
                throttle: Throttle::default(),
                guesses: Guesses::default(),
                known: Known::load(state),
                questions: Questions::default(),
                wrong_codes: HashMap::new(),
                new_secrets: Vec::new(),
                used: Vec::new(),
                root: None,
            }),
            waiting: Semaphore::new(WAITING_MAX),
            strangers: Semaphore::new(STRANGERS_MAX),
            checking: Semaphore::new(1),
        })
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn needs_setup(&self) -> bool {
        self.inner().saved.is_none()
    }

    /// Why nobody may do the setup, although there is no user.
    pub fn closed(&self) -> Option<Closed> {
        self.closed.filter(|_| self.needs_setup())
    }

    /// Runs one password check or hash at a time, away from the network. `stranger`: for whom, if it is a login at an address that is not known.
    async fn slowly<T: Send + 'static>(
        &self,
        ip: IpAddr,
        stranger: Option<&Whose>,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, Denied> {
        let _stranger = match stranger {
            Some(_) => Some(self.strangers.try_acquire().map_err(|_| Denied::Busy)?),
            None => None,
        };
        let _place = self.waiting.try_acquire().map_err(|_| Denied::Busy)?;
        let _turn = self.checking.acquire().await.map_err(|_| Denied::Busy)?;
        // Tries that came in together must not all get past the delay.
        {
            let (mut inner, now) = (self.inner(), Instant::now());
            inner.throttle.check(ip, now)?;
            if let Some(whose) = stranger {
                inner.not_slow(whose, now)?;
                inner.guesses.begins(whose, now);
            }
        }
        tokio::task::spawn_blocking(work)
            .await
            .map_err(|_| Denied::Busy)
    }

    /// Whoever comes first makes the first user, who is an administrator. There is no code: the owner chose that. Returns the cookie value of the new session.
    pub async fn setup(
        &self,
        ip: IpAddr,
        browser: &str,
        name: &str,
        password: String,
    ) -> Result<String, Denied> {
        let name = AuthFile::default().name(name, None)?;
        if !self.needs_setup() {
            return Err(Denied::State);
        }
        if self.closed.is_some() {
            return Err(Denied::Card);
        }
        fit(&password)?;
        let (stored, root) = self.stored(ip, password, self.system).await?;
        let mut inner = self.inner();
        // Another one may have been faster.
        if inner.saved.is_some() {
            return Err(Denied::State);
        }
        let first = User {
            id: hex(&random::<8>()),
            name,
            rights: Rights::ALL,
            enabled: true,
            password: stored,
            passkeys: Vec::new(),
            codes: None,
            tokens: Vec::new(),
        };
        let id = first.id.clone();
        let place = self.system.then(|| Root {
            user: id.clone(),
            mark: None,
        });
        let mut file = AuthFile {
            users: vec![first],
            root: place,
        };
        file.new_password(&id, root.as_ref());
        self.store_root(&mut inner, file, root)?;
        inner.remember(ip, &id);
        Ok(inner.open(ip, browser, &id, None))
    }

    /// With another password for `root`, if it is the one of the first administrator.
    fn store_root(
        &self,
        inner: &mut Inner,
        file: AuthFile,
        root: Option<RootHash>,
    ) -> Result<(), Denied> {
        self.store(inner, file)?;
        if root.is_some() {
            inner.root = root;
        }
        Ok(())
    }

    fn store(&self, inner: &mut Inner, mut file: AuthFile) -> Result<(), Denied> {
        // Later, as an administrator again, that user has to log in once.
        if file.first().is_none()
            && let Some(root) = &mut file.root
        {
            root.mark = None;
        }
        let text = file.write().ok_or(Denied::Storage)?;
        files::save(&self.file, text.as_bytes()).map_err(|_| Denied::Storage)?;
        inner.saved = Some(file);
        // Whoever follows this waits for our lock.
        self.root_changes.send_replace(());
        Ok(())
    }

    // ---- The password of root ----

    /// Tells that something about the users changed.
    pub fn root_changes(&self) -> watch::Receiver<()> {
        self.root_changes.subscribe()
    }

    /// What the system must do, when `root` has the password with this mark now. `None`: all is as it should be.
    pub fn root_step(&self, has: Option<Mark>) -> Option<SystemChange> {
        // Nobody knows whose password it is, and somebody may need it to repair the file with the users.
        if self.closed == Some(Closed::Lost) {
            return None;
        }
        let mut inner = self.inner();
        let mark = inner.saved.as_ref().and_then(AuthFile::mark);
        if mark.is_some() && has == mark {
            inner.root = None;
            return None;
        }
        if let Some(hash) = inner.root.take_if(|h| Some(h.mark()) == mark) {
            return Some(SystemChange::Root(hash));
        }
        if mark.is_some() {
            // It is lost, or `root` has another one.
            self.forget_root(&mut inner);
        }
        has.map(|_| SystemChange::Locked)
    }

    /// The system did not take the password.
    pub fn root_failed(&self) {
        self.forget_root(&mut self.inner());
    }

    fn forget_root(&self, inner: &mut Inner) {
        inner.root = None;
        let Some(mut file) = inner.saved.clone() else {
            return;
        };
        if let Some(root) = &mut file.root {
            root.mark = None;
        }
        // Without room for it the next start finds the same difference again.
        if self.store(inner, file.clone()).is_err() {
            inner.saved = Some(file);
        }
    }

    /// Gives `root` this password, if it belongs to the first administrator and `root` has none. The caller has just checked it.
    pub async fn give_root(&self, id: &str, password: String) {
        let lacks = |inner: &Inner| {
            let file = inner.file().ok()?;
            let first = file.first().filter(|u| u.id == id)?;
            file.mark().is_none().then(|| first.password.hash.clone())
        };
        let Some(before) = lacks(&self.inner()).filter(|_| self.system) else {
            return;
        };
        let Some(hash) = self.root_hash(password).await else {
            return;
        };
        let mut inner = self.inner();
        // There may be another password now.
        if lacks(&inner) != Some(before) {
            return;
        }
        let Ok(mut file) = inner.file().cloned() else {
            return;
        };
        file.new_password(id, Some(&hash));
        if self.store_root(&mut inner, file, Some(hash)).is_err() {
            crate::log("could not store which password root has");
        }
    }

    async fn root_hash(&self, password: String) -> Option<RootHash> {
        let _turn = self.checking.acquire().await.ok()?;
        let made = tokio::task::spawn_blocking(move || root_hash(&password));
        made.await.ok()?
    }

    /// Whose password `root` has. `None`: there is no such user now.
    pub fn first(&self) -> Option<(String, String)> {
        let inner = self.inner();
        let first = inner.saved.as_ref()?.first()?;
        Some((first.id.clone(), first.name.clone()))
    }

    /// From now on whoever asks is the first administrator. Only when there is none.
    pub async fn take_root(
        &self,
        ip: IpAddr,
        who: &SignedIn,
        password: String,
    ) -> Result<(), Denied> {
        let free = || match self.first() {
            None if self.system => Ok(()),
            _ => Err(Denied::State),
        };
        free()?;
        self.check(ip, who, password.clone()).await?;
        let hash = self.root_hash(password).await.ok_or(Denied::Unfit)?;
        free()?;
        let mut inner = self.inner();
        who.still()?;
        let mut file = inner.file()?.clone();
        if !file.user(&who.user)?.is_administrator() {
            return Err(Denied::Rights);
        }
        file.root = Some(Root {
            user: who.user.clone(),
            mark: Some(hash.mark().to_string()),
        });
        self.store_root(&mut inner, file, Some(hash))
    }

    /// A question for a passkey, to confirm that whoever is logged in is still there.
    pub fn confirm_question(&self, who: &SignedIn) -> String {
        let purpose = format!("confirm {}", who.id);
        self.inner().questions.ask(&purpose, Instant::now())
    }

    /// Whether an own passkey answered it.
    pub fn confirm(
        &self,
        ip: IpAddr,
        who: &SignedIn,
        answer: &Answer,
        site: &Site,
    ) -> Result<(), Denied> {
        let (now, purpose) = (Instant::now(), format!("confirm {}", who.id));
        let mut inner = self.inner();
        inner.throttle.check(ip, now)?;
        who.still()?;
        let mut file = inner.file()?.clone();
        let mut mine = file.user_mut(&who.user)?.passkeys.iter_mut();
        let right = mine.find(|p| p.id == answer.id).and_then(|p| {
            let count = inner.questions.verify(answer, p, &purpose, site, now)?;
            Some(p.used(count))
        });
        let Some(counted) = right else {
            inner.throttle.wrong(ip, Some(&who.user), now);
            return Err(Denied::Wrong);
        };
        if counted && self.store(&mut inner, file).is_err() {
            crate::log("could not store the counter of a passkey");
        }
        inner.throttle.right(ip, &who.user);
        Ok(())
    }

    /// Whether this is the password of whoever is logged in. A login alone is not enough to change something important.
    pub async fn check(&self, ip: IpAddr, who: &SignedIn, password: String) -> Result<(), Denied> {
        let stored = {
            let inner = self.inner();
            inner.file()?.user(&who.user)?.password.clone()
        };
        let whose = Some((who.user.clone(), stored));
        self.compare(ip, whose, None, password).await?;
        // The rights may have changed in the meantime.
        who.still()
    }

    /// `whose`: the id of the user and the password. `None`: nobody has it, but the check takes as long.
    async fn compare(
        &self,
        ip: IpAddr,
        whose: Option<(String, Stored)>,
        stranger: Option<Whose>,
        password: String,
    ) -> Result<(), Denied> {
        let (id, stored) = whose.unzip();
        let stored = {
            let inner = self.inner();
            let now = Instant::now();
            inner.throttle.check(ip, now)?;
            if let Some(whose) = &stranger {
                inner.not_slow(whose, now)?;
            }
            stored.unwrap_or_else(|| inner.nobody.clone())
        };
        let right = password.len() <= PASSWORD_MAX
            && self
                .slowly(ip, stranger.as_ref(), move || stored.matches(&password))
                .await?;
        let mut inner = self.inner();
        match id {
            Some(id) if right => {
                inner.throttle.right(ip, &id);
                Ok(())
            }
            id => {
                let now = Instant::now();
                inner.throttle.wrong(ip, id.as_deref(), now);
                if let Some(whose) = stranger
                    && inner.guesses.wrong(whose, now)
                {
                    crate::log(
                        "many wrong passwords for one name: logins from new addresses are slow",
                    );
                }
                Err(Denied::Wrong)
            }
        }
    }

    /// Returns the cookie value of the new session. An unknown name, a disabled user and a wrong password look the same.
    pub async fn login(
        &self,
        ip: IpAddr,
        browser: &str,
        name: &str,
        password: String,
        code: Option<&str>,
    ) -> Result<String, Denied> {
        let (whose, stranger) = {
            let inner = self.inner();
            let user = inner.file()?.typed(name);
            let (home, now) = (one_home(ip), codes::now());
            let stranger = match user {
                Some(u) if inner.known.has(&u.id, home, now) => None,
                Some(u) => Some(Whose::User(u.id.clone())),
                None => Some(Whose::name(name)),
            };
            let user = user.filter(|u| u.enabled);
            (user.map(|u| (u.id.clone(), u.password.clone())), stranger)
        };
        let typed = self.system.then(|| password.clone());
        self.compare(ip, whose.clone(), stranger, password).await?;
        let (id, stored) = whose.ok_or(Denied::Wrong)?;
        let cookie = {
            let mut inner = self.inner();
            // The user may have been changed in the meantime.
            let user = inner.file()?.user(&id).map_err(|_| Denied::Wrong)?;
            if !user.enabled || user.password.hash != stored.hash {
                return Err(Denied::Wrong);
            }
            if user.codes.is_some() {
                self.use_code(&mut inner, &id, code)?;
            }
            inner.remember(ip, &id);
            inner.open(ip, browser, &id, None)
        };
        if let Some(password) = typed {
            self.give_root(&id, password).await;
        }
        Ok(cookie)
    }

    /// Checks the code of somebody who knows the password, and uses it up.
    fn use_code(&self, inner: &mut Inner, id: &str, code: Option<&str>) -> Result<(), Denied> {
        let typed = code.map(tidy).filter(|c| !c.is_empty());
        let typed = typed.ok_or(Denied::Code)?;
        let (now, from_app) = (Instant::now(), codes::from_app(&typed));
        inner
            .wrong_codes
            .retain(|_, t| now < t.last + Throttle::FORGET);
        if from_app && let Some(t) = inner.wrong_codes.get(id) {
            let end = t.last + Throttle::delay(t.wrong);
            if now < end {
                return Err(Denied::Wait(end - now));
            }
        }
        let mut file = inner.file()?.clone();
        let user = file.user_mut(id)?;
        let name = user.name.clone();
        let codes = user.codes.as_mut().ok_or(Denied::State)?;
        let checked = codes.check(&typed, codes::now());
        let left = codes.left();
        match checked {
            Checked::Right => {
                // The code counts as used at least until a restart, also when there is no room to store it.
                if self.store(inner, file.clone()).is_err() {
                    crate::log("could not store that a login code was used");
                    inner.saved = Some(file);
                }
                inner.wrong_codes.remove(id);
                Ok(())
            }
            Checked::Recovery => {
                // This one must never work again.
                self.store(inner, file)?;
                inner.wrong_codes.remove(id);
                crate::log(&format!("{name:?} used a recovery code; {left} are left"));
                Ok(())
            }
            Checked::Wrong | Checked::Clock => {
                if from_app {
                    let t = inner.wrong_codes.entry(id.to_owned()).or_insert(Tries {
                        wrong: 0,
                        last: now,
                        of: None,
                    });
                    (t.wrong, t.last) = (t.wrong.saturating_add(1), now);
                }
                crate::log(&format!(
                    "right password, but a wrong login code for {name:?}"
                ));
                Err(match checked {
                    Checked::Clock => Denied::Clock,
                    _ => Denied::WrongCode,
                })
            }
        }
    }

    // ---- Login codes ----

    pub fn codes(&self, who: &SignedIn) -> Result<CodesInfo, Denied> {
        let inner = self.inner();
        let codes = &inner.file()?.user(&who.user)?.codes;
        Ok(CodesInfo {
            on: codes.is_some(),
            recovery: codes.as_ref().map_or(0, Codes::left),
        })
    }

    /// A secret for the app: as text and as a link. It counts after [`Auth::turn_on_codes`].
    pub async fn new_codes(
        &self,
        ip: IpAddr,
        who: &SignedIn,
        password: String,
        device: &str,
    ) -> Result<(String, String), Denied> {
        self.check(ip, who, password).await?;
        let (secret, made) = (Secret::new(), Instant::now());
        let texts = (secret.text(), secret.link(&who.name, device));
        let mut inner = self.inner();
        inner.forget_secrets(&who.id, made);
        inner.new_secrets.push(NewSecret {
            session: who.id.clone(),
            made,
            secret,
        });
        Ok(texts)
    }

    /// With a code that shows that the app has the secret. Ends the other sessions of this user, which had no code, and returns the recovery codes.
    pub fn turn_on_codes(&self, who: &SignedIn, code: &str) -> Result<Vec<String>, Denied> {
        let (mut inner, now) = (self.inner(), Instant::now());
        who.still()?;
        let mut new = inner.new_secrets.iter();
        let new = new.find(|n| n.session == who.id && now < n.made + NEW_SECRET);
        let made = new.ok_or(Denied::State)?.secret;
        let made = made.accept(&tidy(code), codes::now());
        let (codes, recovery) = made.map_err(|c| match c {
            Checked::Clock => Denied::Clock,
            _ => Denied::WrongCode,
        })?;
        let mut file = inner.file()?.clone();
        file.user_mut(&who.user)?.codes = Some(codes);
        self.store(&mut inner, file)?;
        inner.forget_secrets(&who.id, now);
        inner.wrong_codes.remove(&who.user);
        inner
            .sessions
            .retain(|s| s.user != who.user || s.id == who.id);
        Ok(recovery)
    }

    /// Whoever does it proved the password before.
    pub fn turn_off_codes(&self, who: &SignedIn) -> Result<(), Denied> {
        let mut inner = self.inner();
        who.still()?;
        let mut file = inner.file()?.clone();
        file.user_mut(&who.user)?.codes = None;
        self.store(&mut inner, file)
    }

    /// Whoever does it proved the password before.
    pub fn new_recovery_codes(&self, who: &SignedIn) -> Result<Vec<String>, Denied> {
        let mut inner = self.inner();
        who.still()?;
        let mut file = inner.file()?.clone();
        let codes = file.user_mut(&who.user)?.codes.as_mut();
        let new = codes.ok_or(Denied::State)?.renew();
        self.store(&mut inner, file)?;
        Ok(new)
    }

    /// Whether there is a passkey for this name.
    pub fn has_passkeys(&self, site: &Site) -> bool {
        let inner = self.inner();
        let mut all = inner.saved.iter().flat_map(AuthFile::passkeys);
        all.any(|p| p.site == site.name)
    }

    pub fn passkeys(&self, who: &SignedIn) -> Vec<PasskeyInfo> {
        let inner = self.inner();
        let mine = inner.file().and_then(|f| f.user(&who.user));
        let info = mine.iter().flat_map(|u| &u.passkeys).map(|p| PasskeyInfo {
            id: p.id.clone(),
            name: p.name.clone(),
            site: p.site.clone(),
        });
        info.collect()
    }

    /// The passkeys that belong to an address that begins with one of these names. From others `user` learns only whose they are.
    pub fn passkeys_of(&self, names: &[String], user: &str) -> Vec<PasskeyOf> {
        let inner = self.inner();
        let file = inner.file().ok();
        let users = file.iter().flat_map(|f| &f.users);
        let all = users.flat_map(|u| u.passkeys.iter().map(move |p| (u, p)));
        all.filter(|(_, p)| {
            let first = p.site.split('.').next();
            first.is_some_and(|f| names.iter().any(|n| n == f))
        })
        .map(|(u, p)| PasskeyOf {
            user: u.name.clone(),
            name: (u.id == user).then(|| p.name.clone()),
            site: p.site.clone(),
        })
        .collect()
    }

    /// A question for a new passkey, for somebody who is logged in and knows the password.
    pub async fn new_passkey(
        &self,
        ip: IpAddr,
        who: &SignedIn,
        password: String,
    ) -> Result<String, Denied> {
        self.check(ip, who, password).await?;
        let inner = self.inner();
        if inner.file()?.user(&who.user)?.passkeys.len() >= PASSKEYS_MAX {
            return Err(Denied::Many);
        }
        let purpose = format!("new {}", who.id);
        Ok(inner.questions.ask(&purpose, Instant::now()))
    }

    /// A permit for one update, for somebody who is logged in and knows the password.
    pub async fn permit(
        &self,
        ip: IpAddr,
        who: &SignedIn,
        password: String,
    ) -> Result<String, Denied> {
        self.check(ip, who, password).await?;
        let purpose = format!("update {}", who.id);
        Ok(self.inner().questions.ask(&purpose, Instant::now()))
    }

    /// Whether the permit is for this session. It counts once.
    pub fn is_permitted(&self, permit: &str, session: &str) -> bool {
        let purpose = format!("update {session}");
        let mut inner = self.inner();
        inner.questions.redeem(permit, &purpose, Instant::now())
    }

    pub fn add_passkey(&self, new: &New, who: &SignedIn, site: &Site) -> Result<(), Denied> {
        let mut inner = self.inner();
        who.still()?;
        let purpose = format!("new {}", who.id);
        let made = inner.questions.accept(new, &purpose, site, Instant::now());
        let made = made.ok_or(Denied::Wrong)?;
        let mut file = inner.file()?.clone();
        // It says who logs in, so two users cannot have the same.
        let of_others = |u: &User| u.id != who.user && u.passkeys.iter().any(|p| p.id == made.id);
        if file.users.iter().any(of_others) {
            return Err(Denied::Wrong);
        }
        let mine = &mut file.user_mut(&who.user)?.passkeys;
        mine.retain(|p| p.id != made.id);
        if mine.len() >= PASSKEYS_MAX {
            return Err(Denied::Many);
        }
        mine.push(made);
        self.store(&mut inner, file)
    }

    /// Removes an own passkey and ends the sessions that it opened. `false` if there is none with this id.
    pub fn remove_passkey(&self, who: &SignedIn, id: &str) -> Result<bool, Denied> {
        let mut inner = self.inner();
        let mut file = inner.file()?.clone();
        let mine = &mut file.user_mut(&who.user)?.passkeys;
        let before = mine.len();
        mine.retain(|p| p.id != id);
        if mine.len() == before {
            return Ok(false);
        }
        self.store(&mut inner, file)?;
        inner.sessions.retain(|s| s.passkey.as_deref() != Some(id));
        Ok(true)
    }

    /// A question for a login. Anybody may ask.
    pub fn passkey_question(&self) -> String {
        self.inner().questions.ask(LOGIN, Instant::now())
    }

    /// Returns the cookie value of the new session.
    pub fn passkey_login(
        &self,
        ip: IpAddr,
        browser: &str,
        answer: &Answer,
        site: &Site,
    ) -> Result<String, Denied> {
        let now = Instant::now();
        let mut inner = self.inner();
        inner.throttle.check(ip, now)?;
        let mut file = inner.file()?.clone();
        let users = file.users.iter_mut().filter(|u| u.enabled);
        let mut all = users.flat_map(|u| u.passkeys.iter_mut().map(|p| (&u.id, p)));
        let right = all.find(|(_, p)| p.id == answer.id).and_then(|(id, p)| {
            let count = inner.questions.verify(answer, p, LOGIN, site, now)?;
            Some((id.clone(), p.used(count)))
        });
        let Some((user, counted)) = right else {
            inner.throttle.wrong(ip, None, now);
            return Err(Denied::Wrong);
        };
        // Without room for the new count the person can still get in.
        if counted && self.store(&mut inner, file).is_err() {
            crate::log("could not store the counter of a passkey");
        }
        inner.throttle.right(ip, &user);
        inner.remember(ip, &user);
        Ok(inner.open(ip, browser, &user, Some(answer.id.clone())))
    }

    /// Changes the own password, ends all sessions of this user and returns the cookie value of a new one. `others`: whoever knew the old
    /// password may have added a passkey or a token, so they go too.
    pub async fn change_password(
        &self,
        ip: IpAddr,
        browser: &str,
        who: &SignedIn,
        old: String,
        new: String,
        others: bool,
    ) -> Result<String, Denied> {
        fit(&new)?;
        self.check(ip, who, old).await?;
        let (stored, root) = self.stored(ip, new, self.is_first(&who.user)).await?;
        let mut inner = self.inner();
        who.still()?;
        let mut file = inner.file()?.clone();
        let user = file.user_mut(&who.user)?;
        user.password = stored;
        if others {
            user.passkeys.clear();
            user.tokens.clear();
        }
        file.new_password(&who.user, root.as_ref());
        self.store_root(&mut inner, file, root)?;
        if others {
            // What these programs do ends too.
            inner.used.retain(|u| u.user != who.user);
        }
        inner.sessions.retain(|s| s.user != who.user);
        Ok(inner.open(ip, browser, &who.user, None))
    }

    /// `root`: also the hash for the system.
    async fn stored(
        &self,
        ip: IpAddr,
        password: String,
        root: bool,
    ) -> Result<(Stored, Option<RootHash>), Denied> {
        let cost = self.cost;
        let made = self.slowly(ip, None, move || {
            let root = root.then(|| root_hash(&password)).flatten();
            Stored::new(&password, cost).map(|s| (s, root))
        });
        made.await?.ok_or(Denied::Storage)
    }

    fn is_first(&self, id: &str) -> bool {
        self.system && self.first().is_some_and(|(first, _)| first == id)
    }

    // ---- Users ----

    /// What the page has chosen. Everything that this board has makes an administrator.
    fn given(&self, rights: Rights) -> Result<Rights, Denied> {
        match rights.complete() {
            r if !self.offered.has(r) => Err(Denied::NotHere),
            r if r == self.offered => Ok(Rights::ALL),
            r => Ok(r),
        }
    }

    pub fn users(&self, who: &SignedIn) -> Result<Vec<UserInfo>, Denied> {
        let inner = self.inner();
        let info = inner.file()?.users.iter().map(|u| UserInfo {
            id: u.id.clone(),
            name: u.name.clone(),
            rights: u.rights.only(self.offered),
            enabled: u.enabled,
            passkeys: u.passkeys.len(),
            codes: u.codes.is_some(),
            me: u.id == who.user,
            mine: who.rights.has(u.rights),
        });
        Ok(info.collect())
    }

    /// Adds a user. Whoever does it proved the own password before.
    pub async fn add_user(
        &self,
        ip: IpAddr,
        who: &SignedIn,
        name: &str,
        rights: Rights,
        secret: String,
    ) -> Result<(), Denied> {
        fit(&secret)?;
        let rights = self.given(rights)?;
        may_give(who, Rights::NONE, rights)?;
        // Before the slow part, and once more after it.
        self.inner().file()?.name(name, None)?;
        let (password, _) = self.stored(ip, secret, false).await?;
        let mut inner = self.inner();
        who.still()?;
        let mut file = inner.file()?.clone();
        if file.users.len() >= USERS_MAX {
            return Err(Denied::Users);
        }
        let name = file.name(name, None)?;
        file.users.push(User {
            id: hex(&random::<8>()),
            name,
            rights,
            enabled: true,
            password,
            passkeys: Vec::new(),
            codes: None,
            tokens: Vec::new(),
        });
        self.store(&mut inner, file)
    }

    /// Returns the name before. Changes a user, and what is open for that user follows at once. Whoever does it proved the own password before.
    pub async fn change_user(
        &self,
        ip: IpAddr,
        who: &SignedIn,
        id: &str,
        change: Change,
    ) -> Result<String, Denied> {
        // Without this, a stranger's password would be hashed for nothing.
        may_change(who, self.inner().file()?.user(id)?)?;
        let rights = change.rights.map(|r| self.given(r)).transpose()?;
        let password = match change.secret {
            Some(s) => {
                fit(&s)?;
                Some(self.stored(ip, s, self.is_first(id)).await?)
            }
            None => None,
        };
        let mut inner = self.inner();
        who.still()?;
        let mut file = inner.file()?.clone();
        let administrators = file.administrators();
        may_change(who, file.user(id)?)?;
        let name = change.name.map(|n| file.name(&n, Some(id))).transpose()?;
        let user = file.user_mut(id)?;
        let old = user.name.clone();
        if let Some(rights) = rights {
            may_give(who, user.rights, rights)?;
            user.rights = rights;
        }
        if let Some(name) = name {
            user.name = name;
        }
        if let Some(enabled) = change.enabled {
            user.enabled = enabled;
        }
        // Whoever knew the old password may also have added a passkey or a token.
        let out = password.is_some() || !user.enabled;
        let mut root = None;
        if let Some((p, hash)) = password {
            root = Some(hash);
            user.password = p;
            user.passkeys.clear();
            user.tokens.clear();
        }
        if change.no_codes {
            user.codes = None;
        }
        if administrators > 0 && file.administrators() == 0 {
            return Err(Denied::Last);
        }
        match root {
            Some(hash) => {
                file.new_password(id, hash.as_ref());
                self.store_root(&mut inner, file, hash)?;
            }
            None => self.store(&mut inner, file)?,
        }
        inner.sessions.retain(|s| !out || s.user != id);
        inner.used.retain(|u| u.user != id);
        for s in inner.sessions.iter_mut().filter(|s| s.user == id) {
            // What runs ends and begins again with the new rights. The login stays.
            s.alive = watch::Sender::new(());
        }
        Ok(old)
    }

    /// Returns the name of the deleted user.
    pub fn delete_user(&self, who: &SignedIn, id: &str) -> Result<String, Denied> {
        let mut inner = self.inner();
        who.still()?;
        let mut file = inner.file()?.clone();
        let user = file.user(id)?;
        may_change(who, user)?;
        let name = user.name.clone();
        let administrators = file.administrators();
        file.users.retain(|u| u.id != id);
        if administrators > 0 && file.administrators() == 0 {
            return Err(Denied::Last);
        }
        self.store(&mut inner, file)?;
        inner.sessions.retain(|s| s.user != id);
        inner.used.retain(|u| u.user != id);
        inner.known.forget(id);
        Ok(name)
    }

    /// Finds the session of a cookie and notes that it is in use.
    pub fn session(&self, cookie: &str) -> Option<SignedIn> {
        let token: [u8; 32] = Sha256::digest(unhex::<32>(cookie)?).into();
        let mut inner = self.inner();
        let inner = &mut *inner;
        inner.prune(Instant::now());
        let mut all = inner.sessions.iter_mut();
        let s = all.find(|s| s.token.ct_eq(&token).into())?;
        // Each request sees the rights of this moment. Without a user there are none.
        let user = inner.saved.as_ref()?.user(&s.user).ok()?;
        if !user.enabled {
            return None;
        }
        s.seen = Instant::now();
        Some(SignedIn {
            id: s.id.clone(),
            user: s.user.clone(),
            name: user.name.clone(),
            person: user.name.clone(),
            token: None,
            rights: user.rights,
            offered: self.offered,
            alive: s.alive.subscribe(),
        })
    }

    // ---- Tokens for programs ----

    /// The tokens of whoever asks.
    pub fn tokens(&self, who: &SignedIn) -> Result<Vec<TokenInfo>, Denied> {
        let inner = self.inner();
        let info = inner.file()?.user(&who.user)?.tokens.iter().map(|t| {
            let used = inner.used.iter().find(|u| u.token == t.id);
            TokenInfo {
                id: t.id.clone(),
                name: t.name.clone(),
                created: t.created,
                expires: t.expires,
                used: used.map(|u| u.last.elapsed().as_secs()),
            }
        });
        Ok(info.collect())
    }

    /// Makes a token for whoever asks and knows the password. Nobody can see it again. `days`: `None` for one that never ends.
    pub async fn add_token(
        &self,
        ip: IpAddr,
        who: &SignedIn,
        name: &str,
        days: Option<u32>,
        password: String,
    ) -> Result<String, Denied> {
        // The same rules as for the names of users.
        let name = AuthFile::default().name(name, None)?;
        if days.is_some_and(|d| d == 0 || d > DAYS_MAX) {
            return Err(Denied::State);
        }
        self.check(ip, who, password).await?;
        let mut inner = self.inner();
        who.still()?;
        let mut file = inner.file()?.clone();
        let mine = &mut file.user_mut(&who.user)?.tokens;
        if mine.len() >= TOKENS_MAX {
            return Err(Denied::Users);
        }
        if mine
            .iter()
            .any(|t| t.name.to_lowercase() == name.to_lowercase())
        {
            return Err(Denied::Taken);
        }
        let now = codes::now();
        if days.is_some() && now < codes::BEFORE_US {
            return Err(Denied::Clock);
        }
        let secret: [u8; 32] = random();
        mine.push(Token {
            id: hex(&random::<8>()),
            name,
            hash: hex(&Sha256::digest(secret)),
            created: now,
            expires: days.map(|d| now + u64::from(d) * 24 * 3600),
        });
        self.store(&mut inner, file)?;
        Ok(format!("{TOKEN}{}", hex(&secret)))
    }

    /// Removes an own token, and what uses it ends. Returns its name.
    pub fn remove_token(&self, who: &SignedIn, id: &str) -> Result<String, Denied> {
        let mut inner = self.inner();
        who.still()?;
        let mut file = inner.file()?.clone();
        let mine = &mut file.user_mut(&who.user)?.tokens;
        let i = mine.iter().position(|t| t.id == id).ok_or(Denied::Gone)?;
        let name = mine.remove(i).name;
        self.store(&mut inner, file)?;
        inner.used.retain(|u| u.token != id);
        Ok(name)
    }

    /// Who uses this token, with what the user may do at this moment.
    pub fn program(&self, token: &str) -> Option<SignedIn> {
        let hash: [u8; 32] = Sha256::digest(unhex::<32>(token.strip_prefix(TOKEN)?)?).into();
        let mut inner = self.inner();
        let inner = &mut *inner;
        let users = &inner.saved.as_ref()?.users;
        let mut all = users
            .iter()
            .flat_map(|u| u.tokens.iter().map(move |t| (u, t)));
        let (user, token) =
            all.find(|(_, t)| unhex::<32>(&t.hash).is_some_and(|h| h.ct_eq(&hash).into()))?;
        if !user.enabled || !token.counts(codes::now()) {
            // What it began ends too.
            inner.used.retain(|u| u.token != token.id);
            return None;
        }
        let i = match inner.used.iter().position(|u| u.token == token.id) {
            Some(i) => i,
            None => {
                inner.used.push(Used {
                    token: token.id.clone(),
                    user: user.id.clone(),
                    last: Instant::now(),
                    alive: watch::Sender::new(()),
                });
                inner.used.len() - 1
            }
        };
        let used = &mut inner.used[i];
        used.last = Instant::now();
        Some(SignedIn {
            // No session has such an id.
            id: format!("token {}", token.id),
            user: user.id.clone(),
            name: format!("{} with the token {}", user.name, token.name),
            person: user.name.clone(),
            token: Some(token.name.clone()),
            rights: user.rights.without(Rights::USERS),
            offered: self.offered,
            alive: used.alive.subscribe(),
        })
    }

    /// Notes that a session is in use. `false` if it ended.
    pub fn touch(&self, id: &str) -> bool {
        let mut inner = self.inner();
        inner.prune(Instant::now());
        match inner.sessions.iter_mut().find(|s| s.id == id) {
            Some(s) => {
                s.seen = Instant::now();
                true
            }
            None => false,
        }
    }

    /// Ends a session of this user.
    pub fn end(&self, user: &str, id: &str) -> bool {
        let mut inner = self.inner();
        let before = inner.sessions.len();
        inner.sessions.retain(|s| s.id != id || s.user != user);
        inner.sessions.len() < before
    }

    /// The sessions of whoever asks.
    pub fn list(&self, who: &SignedIn) -> Vec<SessionInfo> {
        let mut inner = self.inner();
        inner.prune(Instant::now());
        let mine = inner.sessions.iter().filter(|s| s.user == who.user);
        let info = mine.map(|s| SessionInfo {
            id: s.id.clone(),
            created: s.created.elapsed().as_secs(),
            seen: s.seen.elapsed().as_secs(),
            address: s.address.to_string(),
            browser: s.browser.clone(),
            current: s.id == who.id,
        });
        info.collect()
    }
}

/// Nobody can change a user who may do more: with a new password one could log in as that user.
fn may_change(who: &SignedIn, user: &User) -> Result<(), Denied> {
    let may = who.rights.has(Rights::USERS) && who.rights.has(user.rights);
    may.then_some(()).ok_or(Denied::Rights)
}

/// Nobody gives more than they have, and only administrators let others manage users.
fn may_give(who: &SignedIn, before: Rights, after: Rights) -> Result<(), Denied> {
    let more = after.without(before);
    let managing = more.has(Rights::USERS) && who.rights != Rights::ALL;
    let may = who.rights.has(Rights::USERS) && who.rights.has(more) && !managing;
    may.then_some(()).ok_or(Denied::Rights)
}

impl Inner {
    fn file(&self) -> Result<&AuthFile, Denied> {
        self.saved.as_ref().ok_or(Denied::State)
    }

    /// Forgets the new secret of this session, and all old ones.
    fn forget_secrets(&mut self, session: &str, now: Instant) {
        self.new_secrets
            .retain(|n| n.session != session && now < n.made + NEW_SECRET);
    }

    /// Whether somebody at an address that is not known may try this one now.
    fn not_slow(&self, whose: &Whose, now: Instant) -> Result<(), Denied> {
        self.guesses
            .wait(whose, now)
            .map_or(Ok(()), |t| Err(Denied::Guessed(t)))
    }

    /// Notes that this user logged in there, and has nothing more to prove.
    fn remember(&mut self, ip: IpAddr, id: &str) {
        let users = self.saved.as_ref().map_or(&[][..], |f| &f.users);
        let is_user = |id: &str| users.iter().any(|u| u.id == id);
        self.known.add(id, one_home(ip), codes::now(), is_user);
    }

    fn prune(&mut self, now: Instant) {
        self.sessions
            .retain(|s| now < s.seen + SESSION_IDLE && now < s.created + SESSION_AGE);
    }

    fn open(&mut self, ip: IpAddr, browser: &str, user: &str, passkey: Option<String>) -> String {
        let now = Instant::now();
        self.prune(now);
        let all = self.sessions.iter().enumerate();
        let mine = all.filter(|(_, s)| s.user == user);
        if mine.clone().count() >= SESSIONS_MAX
            && let Some((i, _)) = mine.min_by_key(|(_, s)| s.seen)
        {
            self.sessions.remove(i);
        }
        let cookie: [u8; 32] = random();
        self.sessions.push(Session {
            id: hex(&random::<8>()),
            user: user.to_owned(),
            token: Sha256::digest(cookie).into(),
            created: now,
            seen: now,
            address: ip.to_canonical(),
            browser: browser
                .chars()
                .filter(|c| !c.is_control())
                .take(200)
                .collect(),
            passkey,
            alive: watch::Sender::new(()),
        });
        hex(&cookie)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHEAP: Cost = Cost {
        memory_kib: 64,
        passes: 1,
    };
    const IP: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(192, 0, 2, 1));
    const OTHER: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(192, 0, 2, 2));
    const PASSWORD: &str = "a good password";

    struct Dir(PathBuf);
    impl Dir {
        fn new() -> Self {
            let d = std::env::temp_dir().join(format!("gluur-auth-{}", hex(&random::<8>())));
            std::fs::create_dir(&d).unwrap();
            Dir(d)
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    async fn ready(dir: &Dir) -> (Auth, String) {
        let a = Auth::load(&dir.0, CHEAP, false, Rights::ALL, false).unwrap();
        let cookie = a.setup(IP, "Test", FIRST, PASSWORD.into()).await.unwrap();
        (a, cookie)
    }

    #[tokio::test]
    async fn the_first_visitor_is_the_owner_and_only_that_one() {
        let dir = Dir::new();
        let a = Auth::load(&dir.0, CHEAP, false, Rights::ALL, false).unwrap();
        assert_eq!(
            a.login(IP, "", "", PASSWORD.into(), None).await,
            Err(Denied::State)
        );
        assert_eq!(
            a.setup(IP, "", FIRST, "short".into()).await,
            Err(Denied::Unfit)
        );
        let cookie = a.setup(IP, "", FIRST, PASSWORD.into()).await.unwrap();
        assert!(a.session(&cookie).is_some());
        assert_eq!(
            a.setup(IP, "", FIRST, PASSWORD.into()).await,
            Err(Denied::State)
        );
        assert!(!a.needs_setup());

        // After a restart the password is still there and nobody can do the setup again.
        let b = Auth::load(&dir.0, CHEAP, false, Rights::ALL, false).unwrap();
        assert!(!b.needs_setup());
        assert!(b.session(&cookie).is_none(), "sessions end with a restart");
        assert!(b.login(IP, "", "", PASSWORD.into(), None).await.is_ok());
    }

    #[tokio::test]
    async fn two_setups_at_once_give_one_owner() {
        let dir = Dir::new();
        let a = Auth::load(&dir.0, CHEAP, false, Rights::ALL, false).unwrap();
        let (x, y) = tokio::join!(
            a.setup(IP, "", "one", "first password".into()),
            a.setup(OTHER, "", "two", "second password".into())
        );
        assert_eq!(x.is_ok() as u8 + y.is_ok() as u8, 1);
    }

    #[tokio::test]
    async fn a_damaged_file_does_not_open_the_setup() {
        let dir = Dir::new();
        for text in ["password = 3", "", "\0\0\0"] {
            std::fs::write(dir.0.join("auth.toml"), text).unwrap();
            let a = Auth::load(&dir.0, CHEAP, false, Rights::ALL, false).unwrap();
            assert_eq!(a.closed(), Some(Closed::Lost));
            assert!(a.setup(IP, "", "me", PASSWORD.into()).await.is_err());
            let still = std::fs::read_to_string(dir.0.join("auth.toml")).unwrap();
            assert_eq!(still, text, "somebody may still repair it");
        }
        // It cannot be read at all, or its place is missing.
        std::fs::remove_file(dir.0.join("auth.toml")).unwrap();
        let a = Auth::load(&dir.0, CHEAP, false, Rights::ALL, true).unwrap();
        assert_eq!(a.closed(), Some(Closed::Lost));
        std::fs::create_dir(dir.0.join("auth.toml")).unwrap();
        let a = Auth::load(&dir.0, CHEAP, false, Rights::ALL, false).unwrap();
        assert_eq!(a.closed(), Some(Closed::Lost));
    }

    /// The power went while the first user was written. Nobody has seen that it worked, so the device is still new.
    #[tokio::test]
    async fn a_power_cut_during_the_first_setup_leaves_it_open() {
        let dir = Dir::new();
        for text in ["", "[[users]]\nname = \"m"] {
            std::fs::write(dir.0.join("auth.new"), text).unwrap();
            let a = Auth::load(&dir.0, CHEAP, false, Rights::ALL, false).unwrap();
            assert!(a.needs_setup() && a.closed().is_none());
        }
        ready(&dir).await;
    }

    #[tokio::test]
    async fn the_password_is_not_in_the_file_and_only_we_can_read_it() {
        use std::os::unix::fs::PermissionsExt;
        let dir = Dir::new();
        ready(&dir).await;
        let file = dir.0.join("auth.toml");
        assert!(!std::fs::read_to_string(&file).unwrap().contains(PASSWORD));
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[tokio::test]
    async fn guessing_gets_slower_for_the_guesser_only() {
        let dir = Dir::new();
        let (a, _) = ready(&dir).await;
        for _ in 0..3 {
            assert_eq!(
                a.login(OTHER, "", "", "wrong password".into(), None).await,
                Err(Denied::Wrong)
            );
        }
        // Also the right password has to wait now.
        assert!(matches!(
            a.login(OTHER, "", "", PASSWORD.into(), None).await,
            Err(Denied::Wait(_))
        ));
        assert!(a.login(IP, "", "", PASSWORD.into(), None).await.is_ok());
    }

    #[tokio::test]
    async fn guessing_from_many_addresses_gets_slow_and_does_not_lock_out() {
        let dir = Dir::new();
        let (a, cookie) = ready(&dir).await;
        let far = |n: u8| IpAddr::from([198, 51, 100, n]);
        // A name that nobody has does the same, so nobody learns who exists.
        for name in [FIRST, "nobody"] {
            for n in 0..40 {
                let r = a.login(far(n), "", name, "wrong password".into(), None);
                match r.await {
                    Err(Denied::Wrong) if n < 10 => {}
                    Err(Denied::Guessed(t)) if n >= 10 => assert!(t.as_secs() <= 30),
                    r => panic!("{name} {n}: {r:?}"),
                }
            }
        }
        // The right password at a new address waits too. Where the owner logged in before it does not, also after a restart.
        let right = async |a: &Auth, ip| a.login(ip, "", FIRST, PASSWORD.into(), None).await;
        assert!(matches!(right(&a, far(50)).await, Err(Denied::Guessed(_))));
        assert!(right(&a, IP).await.is_ok());
        // Whoever is logged in does not wait anywhere.
        let me = a.session(&cookie).unwrap();
        assert_eq!(a.check(far(51), &me, PASSWORD.into()).await, Ok(()));
        let b = Auth::load(&dir.0, CHEAP, false, Rights::ALL, false).unwrap();
        for n in 0..10 {
            let r = b.login(far(n), "", "", "wrong password".into(), None);
            assert_eq!(r.await, Err(Denied::Wrong));
        }
        assert!(matches!(right(&b, far(50)).await, Err(Denied::Guessed(_))));
        assert!(right(&b, IP).await.is_ok());
    }

    #[tokio::test]
    async fn many_logins_at_once_leave_a_place_for_known_addresses() {
        let dir = Dir::new();
        let (a, _) = ready(&dir).await;
        // Somebody is being checked.
        let turn = a.checking.acquire().await.unwrap();
        let far = |n: u8| {
            let ip = IpAddr::from([198, 51, 100, n]);
            a.login(ip, "", "", "wrong password".into(), None)
        };
        let owner = async {
            a_turn().await;
            assert_eq!(far(4).await, Err(Denied::Busy));
            let login = a.login(IP, "", "", PASSWORD.into(), None);
            let end = async {
                a_turn().await;
                drop(turn);
            };
            tokio::join!(login, end).0
        };
        let (r1, r2, r3, owner) = tokio::join!(far(1), far(2), far(3), owner);
        assert!([r1, r2, r3].iter().all(|r| *r == Err(Denied::Wrong)));
        assert!(owner.is_ok());
    }

    /// The others go on until they wait.
    async fn a_turn() {
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
    }

    #[test]
    fn the_delay_grows_and_has_an_end() {
        let mut t = Throttle::default();
        let mut now = Instant::now();
        let mut last = Duration::ZERO;
        for _ in 0..40 {
            t.wrong(IP, Some("a"), now);
            let wait = match t.check(IP, now) {
                Err(Denied::Wait(d)) => d,
                _ => Duration::ZERO,
            };
            assert!(wait >= last && wait <= Throttle::LONGEST);
            last = wait;
            now += wait;
            assert!(t.check(IP, now).is_ok());
        }
        assert_eq!(last, Throttle::LONGEST);
        t.wrong(IP, Some("a"), now);
        // A login as somebody else does not help.
        t.right(IP, "b");
        assert!(t.check(IP, now).is_err());
        t.right(IP, "a");
        assert!(t.check(IP, now).is_ok());
        for of in [Some("a"), Some("b"), Some("a"), None] {
            t.wrong(IP, of, now);
        }
        t.right(IP, "a");
        assert!(t.check(IP, now).is_err());
        t.tries.clear();
        assert!(t.tries.is_empty());
        // Neighbours in one IPv6 network count as one; many networks do not fill the memory.
        t.wrong("2001:db8::1".parse().unwrap(), None, now);
        t.wrong("2001:db8::2".parse().unwrap(), None, now);
        assert_eq!(t.tries.len(), 1);
        for i in 0..5000u16 {
            t.wrong(Ipv6Addr::new(0x2001, i, 0, 0, 0, 0, 0, 1).into(), None, now);
        }
        assert!(t.tries.len() <= Throttle::ADDRESSES);
    }

    #[tokio::test]
    async fn sessions_can_be_ended_and_a_new_password_ends_all() {
        let dir = Dir::new();
        let (a, first) = ready(&dir).await;
        let second = a
            .login(IP, "Other\n browser", "", PASSWORD.into(), None)
            .await
            .unwrap();
        let (one, two) = (a.session(&first).unwrap(), a.session(&second).unwrap());
        let list = a.list(&one);
        assert_eq!(list.len(), 2);
        assert_eq!(list.iter().filter(|s| s.current).count(), 1);
        assert_eq!(list[1].browser, "Other browser");

        let mut alive = two.alive.clone();
        assert!(a.end(&two.user, &two.id));
        assert!(!a.end(&two.user, &two.id));
        assert!(
            alive.changed().await.is_err(),
            "open connections must notice it"
        );
        assert!(a.session(&second).is_none());

        let wrong = a.change_password(
            IP,
            "",
            &one,
            "not the old one".into(),
            "a new password".into(),
            true,
        );
        assert_eq!(wrong.await, Err(Denied::Wrong));
        let third = a
            .change_password(IP, "", &one, PASSWORD.into(), "a new password".into(), true)
            .await
            .unwrap();
        assert!(a.session(&first).is_none());
        assert!(a.session(&third).is_some());
        assert_eq!(
            a.login(IP, "", "", PASSWORD.into(), None).await,
            Err(Denied::Wrong)
        );
        assert!(
            a.login(IP, "", "", "a new password".into(), None)
                .await
                .is_ok()
        );
    }

    #[tokio::test]
    async fn passkeys_need_the_password_and_end_with_their_sessions() {
        use crate::passkey::tests::{SoftKey, site};
        let dir = Dir::new();
        let (a, first) = ready(&dir).await;
        let me = a.session(&first).unwrap();
        let (key, site) = (SoftKey::new(), site());
        let wrong = a.new_passkey(IP, &me, "wrong password".into()).await;
        assert_eq!(wrong, Err(Denied::Wrong));
        let question = a.new_passkey(IP, &me, PASSWORD.into()).await.unwrap();
        let new = key.make(&question, &site);
        // The question belongs to one session, and nobody can use one for a login.
        let other = a.login(IP, "", "", PASSWORD.into(), None).await.unwrap();
        let other = a.session(&other).unwrap();
        assert_eq!(a.add_passkey(&new, &other, &site), Err(Denied::Wrong));
        let public = key.make(&a.passkey_question(), &site);
        assert_eq!(a.add_passkey(&public, &me, &site), Err(Denied::Wrong));
        assert_eq!(a.add_passkey(&new, &me, &site), Ok(()));
        assert_eq!(a.add_passkey(&new, &me, &site), Err(Denied::Wrong));
        assert!(a.has_passkeys(&site));
        assert!(!a.has_passkeys(&Site::new("other.example.org").unwrap()));
        // Whoever changes the name of the device sees which ones that ends.
        let first = site.name.split('.').next().unwrap().to_owned();
        let of = |names: &[&str], user: &str| {
            let names: Vec<_> = names.iter().map(|n| n.to_string()).collect();
            a.passkeys_of(&names, user)
        };
        let mine = of(&["x", &first], &me.user);
        assert_eq!(mine.len(), 1);
        assert_eq!(mine[0].site, site.name);
        assert!(mine[0].name.is_some());
        let others = of(&[&first], "somebody else");
        assert_eq!((others.len(), &others[0].name), (1, &None));
        assert!(of(&["other", &first[1..]], &me.user).is_empty());

        // They are still there after a restart and with a new password.
        let a = Auth::load(&dir.0, CHEAP, false, Rights::ALL, false).unwrap();
        let first = a.login(IP, "", "", PASSWORD.into(), None).await.unwrap();
        let me = a.session(&first).unwrap();
        let (old, next) = ("a new password", "the next password");
        let new = a.change_password(IP, "", &me, PASSWORD.into(), old.into(), false);
        let owner = new.await.unwrap();
        let me = a.session(&owner).unwrap();
        let answer = key.answer(&a.passkey_question(), &site);
        let cookie = a.passkey_login(IP, "", &answer, &site).unwrap();
        assert!(a.session(&cookie).is_some());
        // The same answer again, and one of a stranger, which counts as guessing.
        for answer in [answer, SoftKey::new().answer(&a.passkey_question(), &site)] {
            let r = a.passkey_login(OTHER, "", &answer, &site);
            assert_eq!(r, Err(Denied::Wrong));
        }
        let answer = key.answer(&a.passkey_question(), &site);
        let strange = SoftKey::new().answer(&a.passkey_question(), &site);
        assert_eq!(
            a.passkey_login(OTHER, "", &strange, &site),
            Err(Denied::Wrong)
        );
        let r = a.passkey_login(OTHER, "", &answer, &site);
        assert!(matches!(r, Err(Denied::Wait(_))));

        let id = a.passkeys(&me)[0].id.clone();
        assert_eq!(a.remove_passkey(&me, "other"), Ok(false));
        assert_eq!(a.remove_passkey(&me, &id), Ok(true));
        assert!(a.session(&cookie).is_none());
        assert!(a.session(&owner).is_some());
        assert_eq!(a.passkey_login(IP, "", &answer, &site), Err(Denied::Wrong));

        // A new password can also remove what somebody else may have added, here and after a restart.
        let question = a.new_passkey(IP, &me, old.into()).await.unwrap();
        a.add_passkey(&key.make(&question, &site), &me, &site)
            .unwrap();
        let new = a.change_password(IP, "", &me, old.into(), next.into(), true);
        let owner = new.await.unwrap();
        assert!(a.passkeys(&a.session(&owner).unwrap()).is_empty());
        let again = Auth::load(&dir.0, CHEAP, false, Rights::ALL, false).unwrap();
        for a in [a, again] {
            let answer = key.answer(&a.passkey_question(), &site);
            let r = a.passkey_login(IP, "", &answer, &site);
            assert_eq!(r, Err(Denied::Wrong));
        }
    }

    /// `[password]` and maybe `[[passkeys]]` were all there was.
    #[tokio::test]
    async fn the_owner_from_before_users_becomes_an_administrator() {
        use crate::passkey::tests::{SoftKey, site};
        let dir = Dir::new();
        let (a, first) = ready(&dir).await;
        let me = a.session(&first).unwrap();
        let (key, site) = (SoftKey::new(), site());
        let question = a.new_passkey(IP, &me, PASSWORD.into()).await.unwrap();
        a.add_passkey(&key.make(&question, &site), &me, &site)
            .unwrap();
        #[derive(Serialize)]
        struct Old {
            password: Stored,
            passkeys: Vec<Passkey>,
        }
        let user = a.inner().file().unwrap().users[0].clone();
        for passkeys in [user.passkeys, Vec::new()] {
            let count = passkeys.len();
            let old = Old {
                password: user.password.clone(),
                passkeys,
            };
            let mut text = toml::to_string(&old).unwrap();
            if count == 0 {
                // Even older: there were no passkeys either.
                text = text.replace("passkeys = []\n", "");
                assert!(!text.contains("passkeys"));
            }
            let path = dir.0.join("auth.toml");
            std::fs::write(&path, &text).unwrap();
            let mut ids = Vec::new();
            // The second time it is a new file already.
            for _ in 0..2 {
                let a = Auth::load(&dir.0, CHEAP, false, Rights::ALL, false).unwrap();
                assert!(!a.needs_setup());
                assert_ne!(std::fs::read_to_string(&path).unwrap(), text);
                // The version before can still read it.
                let now = std::fs::read_to_string(&path).unwrap();
                let before: OneOwner = toml::from_str(&now).unwrap();
                assert!(before.password.matches(PASSWORD) && before.passkeys.len() == count);
                // The owner knows no name.
                for name in ["", "admin", " Admin "] {
                    let c = a.login(IP, "", name, PASSWORD.into(), None).await.unwrap();
                    let who = a.session(&c).unwrap();
                    assert_eq!((who.rights, &who.name[..]), (Rights::ALL, "admin"));
                    assert_eq!(a.passkeys(&who).len(), count);
                    ids.push(who.user);
                }
                if count == 1 {
                    let answer = key.answer(&a.passkey_question(), &site);
                    assert!(a.passkey_login(IP, "", &answer, &site).is_ok());
                }
            }
            ids.dedup();
            assert_eq!(ids, ["gluur"]);
        }
    }

    /// Adds a user and logs in.
    async fn add(a: &Auth, by: &SignedIn, name: &str, rights: Rights) -> (SignedIn, String) {
        a.add_user(IP, by, name, rights, PASSWORD.into())
            .await
            .unwrap();
        let c = a.login(IP, "", name, PASSWORD.into(), None).await.unwrap();
        (a.session(&c).unwrap(), c)
    }

    fn rights(r: Rights) -> Change {
        Change {
            rights: Some(r),
            ..Change::default()
        }
    }

    #[tokio::test]
    async fn nobody_gives_more_than_they_have() {
        let dir = Dir::new();
        let (a, first) = ready(&dir).await;
        let admin = a.session(&first).unwrap();
        let some = Rights::WATCH.and(Rights::POWER).and(Rights::USERS);
        let (manager, _) = add(&a, &admin, "Manager", some).await;
        let (viewer, _) = add(&a, &admin, "Viewer", Rights::WATCH).await;
        let no = Err(Denied::Rights);
        let add = |who: SignedIn, r: Rights| {
            let a = &a;
            async move { a.add_user(IP, &who, "new", r, PASSWORD.into()).await }
        };
        for (who, r) in [
            (&viewer, Rights::NONE),
            (&viewer, Rights::WATCH),
            (&manager, Rights::ALL),
            (&manager, Rights::UPDATES),
            // This one has it, but is no administrator.
            (&manager, Rights::USERS),
        ] {
            assert_eq!(add(who.clone(), r).await, no, "{r:?}");
        }
        // Whoever may do more cannot be changed, and with that not taken over.
        for change in [
            Change {
                secret: Some("a new password".into()),
                ..Change::default()
            },
            Change {
                enabled: Some(false),
                ..Change::default()
            },
            Change {
                name: Some("x".into()),
                ..Change::default()
            },
            rights(Rights::NONE),
        ] {
            let r = a.change_user(IP, &manager, &admin.user, change).await;
            assert_eq!(r, Err(Denied::Rights));
        }
        assert_eq!(a.delete_user(&manager, &admin.user), Err(Denied::Rights));
        let id = &viewer.user;
        for r in [Rights::ALL, Rights::INPUT, Rights::USERS] {
            let given = a.change_user(IP, &manager, id, rights(r)).await;
            assert_eq!(given, Err(Denied::Rights));
        }
        // Neither for oneself.
        let more = rights(some.and(Rights::UPDATES));
        let own = a.change_user(IP, &manager, &manager.user, more).await;
        assert_eq!(own, Err(Denied::Rights));
        // Power brings the screen with it.
        let give = a.change_user(IP, &manager, id, rights(Rights::POWER));
        assert_eq!(give.await, Ok("Viewer".into()));
        let c = a
            .login(IP, "", "viewer", PASSWORD.into(), None)
            .await
            .unwrap();
        let viewer = a.session(&c).unwrap();
        assert_eq!(viewer.rights, Rights::POWER.and(Rights::WATCH));
        assert_eq!(a.delete_user(&manager, id), Ok("Viewer".into()));
        assert_eq!(a.delete_user(&manager, id), Err(Denied::Gone));
        assert!(viewer.still().is_err());
    }

    #[tokio::test]
    async fn a_change_reaches_open_sessions_at_once() {
        let dir = Dir::new();
        let (a, first) = ready(&dir).await;
        let admin = a.session(&first).unwrap();
        let (one, cookie) = add(&a, &admin, "one", Rights::WATCH.and(Rights::IMAGES)).await;
        let (two, _) = add(&a, &admin, "two", Rights::WATCH).await;
        let id = one.user.clone();

        // Fewer rights: what runs ends, and the login stays.
        a.change_user(IP, &admin, &id, rights(Rights::WATCH))
            .await
            .unwrap();
        assert!(one.still().is_err() && two.still().is_ok() && admin.still().is_ok());
        // A right password does not help somebody whose rights just changed.
        let late = a.check(IP, &one, PASSWORD.into()).await;
        assert_eq!(late, Err(Denied::Rights));
        let one = a.session(&cookie).unwrap();
        assert_eq!(one.rights, Rights::WATCH);

        // Disabled: the login ends, and a new one looks like a wrong password.
        let enabled = |on| Change {
            enabled: Some(on),
            ..Change::default()
        };
        a.change_user(IP, &admin, &id, enabled(false))
            .await
            .unwrap();
        assert!(one.still().is_err() && a.session(&cookie).is_none());
        let r = a.login(OTHER, "", "one", PASSWORD.into(), None).await;
        assert_eq!(r, Err(Denied::Wrong));
        a.change_user(IP, &admin, &id, enabled(true)).await.unwrap();
        assert!(a.session(&cookie).is_none());
        let c = a.login(IP, "", "one", PASSWORD.into(), None).await.unwrap();

        // A new password from somebody else.
        let change = Change {
            secret: Some("a new password".into()),
            name: Some("ONE more".into()),
            ..Change::default()
        };
        a.change_user(IP, &admin, &id, change).await.unwrap();
        assert!(a.session(&c).is_none());
        // Also after a restart.
        let a = Auth::load(&dir.0, CHEAP, false, Rights::ALL, false).unwrap();
        let r = a
            .login(IP, "", "one more", "a new password".into(), None)
            .await;
        assert!(r.is_ok());
        let r = a.login(IP, "", "one", "a new password".into(), None).await;
        assert_eq!(r, Err(Denied::Wrong));
    }

    #[tokio::test]
    async fn one_administrator_stays() {
        let dir = Dir::new();
        let (a, first) = ready(&dir).await;
        let admin = a.session(&first).unwrap();
        let off = || Change {
            enabled: Some(false),
            ..Change::default()
        };
        let less = || rights(Rights::ALL.without(Rights::UPDATES));
        let refused = async |who: &SignedIn| {
            for c in [off(), less()] {
                let r = a.change_user(IP, who, &admin.user, c).await;
                assert_eq!(r, Err(Denied::Last));
            }
            assert_eq!(a.delete_user(who, &admin.user), Err(Denied::Last));
        };
        refused(&admin).await;
        let (second, _) = add(&a, &admin, "second", Rights::ALL).await;
        a.change_user(IP, &admin, &second.user, off())
            .await
            .unwrap();
        // One that is disabled does not count.
        refused(&admin).await;
        let on = Change {
            enabled: Some(true),
            ..Change::default()
        };
        a.change_user(IP, &admin, &second.user, on).await.unwrap();
        a.change_user(IP, &admin, &admin.user, less())
            .await
            .unwrap();
        assert!(admin.still().is_err());
    }

    #[tokio::test]
    async fn names_are_checked_and_an_unknown_one_takes_as_long() {
        let dir = Dir::new();
        // Expensive enough to see a difference.
        let cost = Cost {
            memory_kib: 8 * 1024,
            passes: 2,
        };
        let a = Auth::load(&dir.0, cost, false, Rights::ALL, false).unwrap();
        let bad = ["", " ", "a\nb", "a\"b", &"x".repeat(33)[..]];
        for name in bad {
            let r = a.setup(IP, "", name, PASSWORD.into()).await;
            assert_eq!(r, Err(Denied::UserName), "{name:?}");
        }
        let c = a.setup(IP, "", " Zoë ", PASSWORD.into()).await;
        let me = a.session(&c.unwrap()).unwrap();
        assert_eq!(me.name, "Zoë");
        let new = async |name: &str| {
            a.add_user(IP, &me, name, Rights::NONE, PASSWORD.into())
                .await
        };
        for name in bad {
            assert_eq!(new(name).await, Err(Denied::UserName));
        }
        assert_eq!(new("ZOË").await, Err(Denied::Taken));
        // With two users an empty name is nobody.
        assert_eq!(new("two").await, Ok(()));
        // The other tests run at the same time. So the names take turns, and the fastest try of each counts.
        let names = ["two", "three", ""];
        let mut best = [Duration::MAX; 3];
        let alike = |b: &[Duration; 3]| b.iter().max() < b.iter().min().map(|m| *m * 2).as_ref();
        for round in 0..30 {
            for (name, best) in names.iter().zip(&mut best) {
                let from = Instant::now();
                let r = a.login(IP, "", name, "wrong password".into(), None).await;
                *best = from.elapsed().min(*best);
                assert_eq!(r, Err(Denied::Wrong));
                a.inner().throttle.tries.clear();
            }
            if round >= 4 && alike(&best) {
                break;
            }
        }
        assert!(alike(&best), "{best:?}");
        for i in 0..USERS_MAX - 2 {
            // Without the slow password.
            let mut inner = a.inner();
            let mut user = inner.file().unwrap().users[1].clone();
            (user.id, user.name) = (i.to_string(), i.to_string());
            inner.saved.as_mut().unwrap().users.push(user);
        }
        assert_eq!(new("too many").await, Err(Denied::Users));
    }

    #[tokio::test]
    async fn junk_cookies_find_nothing_and_sessions_are_limited() {
        let dir = Dir::new();
        let (a, first) = ready(&dir).await;
        for junk in ["", "x", &"0".repeat(64), &"é".repeat(32), &first[1..]] {
            assert!(a.session(junk).is_none());
        }
        for _ in 0..40 {
            a.inner().open(IP, "", "somebody else", None);
        }
        assert_eq!(a.inner().sessions.len(), 1 + SESSIONS_MAX);
        // They did not push out this one.
        assert!(a.session(&first).is_some());
    }

    #[test]
    fn old_sessions_end() {
        let mut inner = Inner {
            saved: None,
            nobody: Stored::new("", CHEAP).unwrap(),
            sessions: vec![],
            guesses: Guesses::default(),
            known: Known::load(Path::new("/nowhere")),
            throttle: Throttle::default(),
            questions: Questions::default(),
            wrong_codes: HashMap::new(),
            new_secrets: Vec::new(),
            used: Vec::new(),
            root: None,
        };
        inner.open(IP, "", "", None);
        let now = Instant::now();
        inner.prune(now + SESSION_IDLE - Duration::from_secs(5));
        assert_eq!(inner.sessions.len(), 1);
        inner.prune(now + SESSION_IDLE + Duration::from_secs(5));
        assert!(inner.sessions.is_empty());
    }

    /// Turns on the codes and returns the secret and the recovery codes.
    async fn with_codes(a: &Auth, who: &SignedIn) -> (String, Vec<String>) {
        let made = a.new_codes(IP, who, PASSWORD.into(), "kvm").await;
        let secret = made.unwrap().0;
        let code = codes::code_of(&secret, codes::now());
        let recovery = a.turn_on_codes(who, &code).unwrap();
        codes::CLOCK.set(codes::now() + 60);
        (secret, recovery)
    }

    #[tokio::test]
    async fn codes_are_needed_after_they_are_on() {
        let dir = Dir::new();
        let (a, cookie) = ready(&dir).await;
        let me = a.session(&cookie).unwrap();
        let other = a.login(IP, "", "", PASSWORD.into(), None).await.unwrap();
        assert_eq!(a.turn_on_codes(&me, "123456"), Err(Denied::State));
        let r = a.new_codes(IP, &me, "wrong password".into(), "kvm").await;
        assert_eq!(r, Err(Denied::Wrong));
        // A new secret does not count before the app showed that it has it.
        a.new_codes(IP, &me, PASSWORD.into(), "kvm").await.unwrap();
        assert_eq!(a.turn_on_codes(&me, "x"), Err(Denied::WrongCode));
        assert!(!a.codes(&me).unwrap().on);
        a.login(IP, "", "", PASSWORD.into(), None).await.unwrap();

        let (secret, recovery) = with_codes(&a, &me).await;
        assert!(a.session(&cookie).is_some() && a.session(&other).is_none());
        assert!(a.codes(&me).unwrap().on);
        let login = async |a: &Auth, password: &str, code: Option<&str>| {
            a.login(IP, "", "", password.into(), code).await.map(|_| ())
        };
        assert_eq!(login(&a, PASSWORD, None).await, Err(Denied::Code));
        assert_eq!(login(&a, PASSWORD, Some(" ")).await, Err(Denied::Code));
        // Nobody learns without the password that there are codes, and a right one is not used up.
        let code = codes::code_of(&secret, codes::now());
        let wrong = login(&a, "wrong password", Some(&code)).await;
        assert_eq!(wrong, Err(Denied::Wrong));
        let spaced = format!("{} {}", &code[..3], &code[3..]);
        assert_eq!(login(&a, PASSWORD, Some(&spaced)).await, Ok(()));

        // Also after a restart it does not work again, and neither does a recovery code.
        let used = login(&a, PASSWORD, Some(&recovery[0].to_lowercase())).await;
        assert_eq!(used, Ok(()));
        let a = Auth::load(&dir.0, CHEAP, false, Rights::ALL, false).unwrap();
        for c in [&code, &recovery[0]] {
            assert_eq!(login(&a, PASSWORD, Some(c)).await, Err(Denied::WrongCode));
        }
        let text = std::fs::read_to_string(dir.0.join("auth.toml")).unwrap();
        assert!(!text.contains(&recovery[1]) && !text.contains(&recovery[1].replace('-', "")));
    }

    #[tokio::test]
    async fn guessing_codes_gets_slow_from_everywhere_but_does_not_lock_out() {
        let dir = Dir::new();
        let (a, cookie) = ready(&dir).await;
        let me = a.session(&cookie).unwrap();
        let (_, recovery) = with_codes(&a, &me).await;
        let mut waits = 0;
        for i in 0..20 {
            // The right password in between does not make it start again, and neither does another address.
            let ip = IpAddr::from([192, 0, 2, 100 + i]);
            let r = a.login(ip, "", "", PASSWORD.into(), None).await;
            assert_eq!(r, Err(Denied::Code));
            match a.login(ip, "", "", PASSWORD.into(), Some("000000")).await {
                Err(Denied::Wait(_)) => waits += 1,
                r => assert_eq!(r, Err(Denied::WrongCode)),
            }
        }
        assert!(waits > 14, "{waits}");
        let r = a.login(IP, "", "", PASSWORD.into(), Some(&recovery[1]));
        assert!(r.await.is_ok());
    }

    #[tokio::test]
    async fn there_is_a_way_back_without_the_clock_and_without_the_phone() {
        let dir = Dir::new();
        let (a, cookie) = ready(&dir).await;
        let me = a.session(&cookie).unwrap();
        let (secret, recovery) = with_codes(&a, &me).await;
        let now = codes::now();
        codes::CLOCK.set(5000);
        let code = codes::code_of(&secret, now);
        let r = a.login(IP, "", "", PASSWORD.into(), Some(&code)).await;
        assert_eq!(r, Err(Denied::Clock));
        let r = a.login(IP, "", "", PASSWORD.into(), Some(&recovery[9]));
        let me = a.session(&r.await.unwrap()).unwrap();
        assert_eq!(a.codes(&me).unwrap().recovery, 9);
        // With a wrong clock nobody can turn it on, because that needs a code.
        a.new_codes(IP, &me, PASSWORD.into(), "kvm").await.unwrap();
        let r = a.turn_on_codes(&me, &code).map(|_| ());
        assert_eq!(r, Err(Denied::Clock));
        codes::CLOCK.set(now);

        let new = a.new_recovery_codes(&me).unwrap();
        let r = a.login(IP, "", "", PASSWORD.into(), Some(&recovery[8]));
        assert_eq!(r.await, Err(Denied::WrongCode));
        let r = a.login(IP, "", "", PASSWORD.into(), Some(&new[8]));
        assert!(r.await.is_ok());
        a.turn_off_codes(&me).unwrap();
        assert!(a.login(IP, "", "", PASSWORD.into(), None).await.is_ok());
        assert_eq!(a.new_recovery_codes(&me), Err(Denied::State));

        // Somebody who manages users can turn off the codes of another user, and a new password alone does not.
        let (anna, _) = add(&a, &me, "Anna", Rights::WATCH).await;
        with_codes(&a, &anna).await;
        let change = Change {
            secret: Some(PASSWORD.into()),
            ..Change::default()
        };
        a.change_user(IP, &me, &anna.user, change).await.unwrap();
        let r = a.login(IP, "", "Anna", PASSWORD.into(), None).await;
        assert_eq!(r, Err(Denied::Code));
        let change = Change {
            no_codes: true,
            ..Change::default()
        };
        a.change_user(IP, &me, &anna.user, change).await.unwrap();
        let r = a.login(IP, "", "Anna", PASSWORD.into(), None).await;
        assert!(r.is_ok());
    }
}
