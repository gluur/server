//! Password, setup code, login delay and sessions.

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use argon2::{Algorithm, Argon2, Params, Version};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::sync::{Semaphore, watch};

use crate::files::{self, hex, random, unhex};

pub const PASSWORD_MIN: usize = 10;
const PASSWORD_MAX: usize = 256;
/// Letters and digits that are hard to confuse. Eight of them are about 40 bits.
const CODE_LETTERS: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";
const CODE_LEN: usize = 8;
const SESSIONS_MAX: usize = 16;
const SESSION_IDLE: Duration = Duration::from_secs(12 * 3600);
const SESSION_AGE: Duration = Duration::from_secs(7 * 24 * 3600);
/// Logins that may wait for their turn. Each check takes much memory and time, so only one runs.
const WAITING_MAX: usize = 4;

/// Why somebody was not let in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Denied {
    /// Wrong password or code.
    Wrong,
    /// Too many wrong tries; come back after this time.
    Wait(Duration),
    /// Too many logins at the same moment.
    Busy,
    /// The new password is too short or too long.
    Unfit,
    /// Setup after the setup was done, or a login before it.
    State,
    /// Could not store it.
    Storage,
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
struct Stored {
    #[serde(flatten)]
    cost: Cost,
    salt: String,
    hash: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct AuthFile {
    password: Stored,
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
    fn new(password: &str, cost: Cost) -> Option<Self> {
        let salt: [u8; 16] = random();
        Some(Stored {
            cost,
            salt: hex(&salt),
            hash: hex(&hash(password, &salt, cost)?),
        })
    }

    fn matches(&self, password: &str) -> bool {
        let (Some(salt), Some(want)) = (unhex::<16>(&self.salt), unhex::<32>(&self.hash)) else {
            return false;
        };
        hash(password, &salt, self.cost).is_some_and(|h| h.ct_eq(&want).into())
    }
}

/// Slows down guessing, for each address apart, so that a guesser does not lock out the owner.
#[derive(Default)]
struct Throttle {
    tries: HashMap<IpAddr, (u32, Instant)>,
}

impl Throttle {
    const FREE: u32 = 3;
    const LONGEST: Duration = Duration::from_secs(300);
    const FORGET: Duration = Duration::from_secs(3600);
    const ADDRESSES: usize = 1024;

    /// One home usually has a whole /64 of IPv6 addresses.
    fn key(ip: IpAddr) -> IpAddr {
        match ip.to_canonical() {
            IpAddr::V6(v6) => {
                let mut o = v6.octets();
                o[8..].fill(0);
                Ipv6Addr::from(o).into()
            }
            v4 => v4,
        }
    }

    fn delay(wrong: u32) -> Duration {
        match wrong.checked_sub(Self::FREE) {
            None => Duration::ZERO,
            Some(n) => Duration::from_secs(1 << n.min(9)).min(Self::LONGEST),
        }
    }

    fn check(&self, ip: IpAddr, now: Instant) -> Result<(), Denied> {
        let Some((wrong, last)) = self.tries.get(&Self::key(ip)) else {
            return Ok(());
        };
        let end = *last + Self::delay(*wrong);
        if now < end {
            Err(Denied::Wait(end - now))
        } else {
            Ok(())
        }
    }

    fn wrong(&mut self, ip: IpAddr, now: Instant) {
        self.tries.retain(|_, (_, last)| now < *last + Self::FORGET);
        if self.tries.len() >= Self::ADDRESSES
            && let Some(oldest) = self
                .tries
                .iter()
                .min_by_key(|(_, (_, t))| *t)
                .map(|(k, _)| *k)
        {
            self.tries.remove(&oldest);
        }
        let e = self.tries.entry(Self::key(ip)).or_insert((0, now));
        *e = (e.0.saturating_add(1), now);
    }

    fn right(&mut self, ip: IpAddr) {
        self.tries.remove(&Self::key(ip));
    }
}

struct Session {
    id: String,
    /// SHA-256 of the cookie, so that the cookie itself is nowhere in memory.
    token: [u8; 32],
    created: Instant,
    seen: Instant,
    address: IpAddr,
    browser: String,
    /// Dropping this ends everything that runs in the session.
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

/// Proof that a request belongs to a session.
#[derive(Clone)]
pub struct SignedIn {
    pub id: String,
    /// Its `changed` fails when the session ends.
    pub alive: watch::Receiver<()>,
}

struct Inner {
    password: Option<Stored>,
    code: Option<String>,
    sessions: Vec<Session>,
    throttle: Throttle,
}

pub struct Auth {
    file: PathBuf,
    cost: Cost,
    inner: Mutex<Inner>,
    waiting: Semaphore,
    checking: Semaphore,
}

fn new_code() -> String {
    let mut code = String::new();
    while code.len() < CODE_LEN {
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
        .take(2 * CODE_LEN)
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
    pub fn load(state: &Path, cost: Cost) -> io::Result<Self> {
        let file = state.join("auth.toml");
        let password = match std::fs::read_to_string(&file) {
            // A damaged or empty file must not open the setup to everybody, so this is an error.
            Ok(s) => {
                let f: AuthFile =
                    toml::from_str(&s).map_err(|_| io::Error::other("auth.toml is damaged"))?;
                Some(f.password)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        let code = password.is_none().then(new_code);
        Ok(Auth {
            file,
            cost,
            inner: Mutex::new(Inner {
                password,
                code,
                sessions: Vec::new(),
                throttle: Throttle::default(),
            }),
            waiting: Semaphore::new(WAITING_MAX),
            checking: Semaphore::new(1),
        })
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The code for the first setup, as shown to the person at the device. `None` once a password is set.
    pub fn code(&self) -> Option<String> {
        self.inner()
            .code
            .as_ref()
            .map(|c| format!("{}-{}", &c[..4], &c[4..]))
    }

    pub fn needs_setup(&self) -> bool {
        self.inner().password.is_none()
    }

    /// Runs one password check or hash at a time, away from the network.
    async fn slowly<T: Send + 'static>(
        &self,
        ip: IpAddr,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, Denied> {
        let _place = self.waiting.try_acquire().map_err(|_| Denied::Busy)?;
        let _turn = self.checking.acquire().await.map_err(|_| Denied::Busy)?;
        // Tries that came in together must not all get past the delay.
        self.inner().throttle.check(ip, Instant::now())?;
        tokio::task::spawn_blocking(work)
            .await
            .map_err(|_| Denied::Busy)
    }

    /// The first setup. Returns the cookie value of the new session.
    pub async fn setup(
        &self,
        ip: IpAddr,
        browser: &str,
        code: &str,
        password: String,
    ) -> Result<String, Denied> {
        {
            let mut inner = self.inner();
            inner.throttle.check(ip, Instant::now())?;
            let Some(want) = &inner.code else {
                return Err(Denied::State);
            };
            if !bool::from(tidy(code).as_bytes().ct_eq(want.as_bytes())) {
                inner.throttle.wrong(ip, Instant::now());
                return Err(Denied::Wrong);
            }
        }
        fit(&password)?;
        let cost = self.cost;
        let stored = self
            .slowly(ip, move || Stored::new(&password, cost))
            .await?
            .ok_or(Denied::Storage)?;
        let mut inner = self.inner();
        // The code works once, also when it was sent twice at the same time.
        if inner.code.is_none() {
            return Err(Denied::State);
        }
        self.store(&mut inner, stored)?;
        inner.code = None;
        inner.throttle.right(ip);
        Ok(inner.open(ip, browser))
    }

    fn store(&self, inner: &mut Inner, stored: Stored) -> Result<(), Denied> {
        let file = AuthFile { password: stored };
        let text = toml::to_string(&file).map_err(|_| Denied::Storage)?;
        files::save(&self.file, text.as_bytes()).map_err(|_| Denied::Storage)?;
        inner.password = Some(file.password);
        Ok(())
    }

    async fn check(&self, ip: IpAddr, password: String) -> Result<(), Denied> {
        let stored = {
            let inner = self.inner();
            inner.throttle.check(ip, Instant::now())?;
            inner.password.clone().ok_or(Denied::State)?
        };
        let right = password.len() <= PASSWORD_MAX
            && self.slowly(ip, move || stored.matches(&password)).await?;
        let mut inner = self.inner();
        if right {
            inner.throttle.right(ip);
            Ok(())
        } else {
            inner.throttle.wrong(ip, Instant::now());
            Err(Denied::Wrong)
        }
    }

    /// Returns the cookie value of the new session.
    pub async fn login(
        &self,
        ip: IpAddr,
        browser: &str,
        password: String,
    ) -> Result<String, Denied> {
        self.check(ip, password).await?;
        Ok(self.inner().open(ip, browser))
    }

    /// Changes the password, ends all sessions and returns the cookie value of a new one.
    pub async fn change_password(
        &self,
        ip: IpAddr,
        browser: &str,
        old: String,
        new: String,
    ) -> Result<String, Denied> {
        fit(&new)?;
        self.check(ip, old).await?;
        let cost = self.cost;
        let stored = self
            .slowly(ip, move || Stored::new(&new, cost))
            .await?
            .ok_or(Denied::Storage)?;
        let mut inner = self.inner();
        self.store(&mut inner, stored)?;
        inner.sessions.clear();
        Ok(inner.open(ip, browser))
    }

    /// Finds the session of a cookie and notes that it is in use.
    pub fn session(&self, cookie: &str) -> Option<SignedIn> {
        let token: [u8; 32] = Sha256::digest(unhex::<32>(cookie)?).into();
        let mut inner = self.inner();
        inner.prune(Instant::now());
        let s = inner
            .sessions
            .iter_mut()
            .find(|s| s.token.ct_eq(&token).into())?;
        s.seen = Instant::now();
        Some(SignedIn {
            id: s.id.clone(),
            alive: s.alive.subscribe(),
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

    pub fn end(&self, id: &str) -> bool {
        let mut inner = self.inner();
        let before = inner.sessions.len();
        inner.sessions.retain(|s| s.id != id);
        inner.sessions.len() < before
    }

    pub fn list(&self, current: &str) -> Vec<SessionInfo> {
        let mut inner = self.inner();
        inner.prune(Instant::now());
        inner
            .sessions
            .iter()
            .map(|s| SessionInfo {
                id: s.id.clone(),
                created: s.created.elapsed().as_secs(),
                seen: s.seen.elapsed().as_secs(),
                address: s.address.to_string(),
                browser: s.browser.clone(),
                current: s.id == current,
            })
            .collect()
    }
}

impl Inner {
    fn prune(&mut self, now: Instant) {
        self.sessions
            .retain(|s| now < s.seen + SESSION_IDLE && now < s.created + SESSION_AGE);
    }

    fn open(&mut self, ip: IpAddr, browser: &str) -> String {
        let now = Instant::now();
        self.prune(now);
        if self.sessions.len() >= SESSIONS_MAX
            && let Some(i) = (0..self.sessions.len()).min_by_key(|i| self.sessions[*i].seen)
        {
            self.sessions.remove(i);
        }
        let cookie: [u8; 32] = random();
        self.sessions.push(Session {
            id: hex(&random::<8>()),
            token: Sha256::digest(cookie).into(),
            created: now,
            seen: now,
            address: ip.to_canonical(),
            browser: browser
                .chars()
                .filter(|c| !c.is_control())
                .take(200)
                .collect(),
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
        let a = Auth::load(&dir.0, CHEAP).unwrap();
        let code = a.code().unwrap();
        let cookie = a.setup(IP, "Test", &code, PASSWORD.into()).await.unwrap();
        (a, cookie)
    }

    #[tokio::test]
    async fn setup_needs_the_code_and_works_once() {
        let dir = Dir::new();
        let a = Auth::load(&dir.0, CHEAP).unwrap();
        assert_eq!(a.login(IP, "", PASSWORD.into()).await, Err(Denied::State));
        assert_eq!(
            a.setup(IP, "", "AAAA-AAAA", PASSWORD.into()).await,
            Err(Denied::Wrong)
        );
        assert_eq!(
            a.setup(IP, "", "", PASSWORD.into()).await,
            Err(Denied::Wrong)
        );
        let code = a.code().unwrap();
        assert_eq!(
            a.setup(IP, "", &code, "short".into()).await,
            Err(Denied::Unfit)
        );
        // Typed by hand.
        let typed = code.to_lowercase().replace('-', " ");
        let cookie = a.setup(IP, "", &typed, PASSWORD.into()).await.unwrap();
        assert!(a.session(&cookie).is_some());
        assert_eq!(
            a.setup(IP, "", &code, PASSWORD.into()).await,
            Err(Denied::State)
        );
        assert!(a.code().is_none());

        // After a restart the password is still there and no code is given out.
        let b = Auth::load(&dir.0, CHEAP).unwrap();
        assert!(b.code().is_none() && !b.needs_setup());
        assert!(b.session(&cookie).is_none(), "sessions end with a restart");
        assert!(b.login(IP, "", PASSWORD.into()).await.is_ok());
    }

    #[tokio::test]
    async fn two_setups_at_once_give_one_owner() {
        let dir = Dir::new();
        let a = Auth::load(&dir.0, CHEAP).unwrap();
        let code = a.code().unwrap();
        let (x, y) = tokio::join!(
            a.setup(IP, "", &code, "first password".into()),
            a.setup(OTHER, "", &code, "second password".into())
        );
        assert_eq!(x.is_ok() as u8 + y.is_ok() as u8, 1);
    }

    #[test]
    fn a_damaged_file_does_not_open_the_setup() {
        let dir = Dir::new();
        for text in ["password = 3", "", "\0\0\0"] {
            std::fs::write(dir.0.join("auth.toml"), text).unwrap();
            assert!(Auth::load(&dir.0, CHEAP).is_err());
        }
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
                a.login(OTHER, "", "wrong password".into()).await,
                Err(Denied::Wrong)
            );
        }
        // Also the right password has to wait now.
        assert!(matches!(
            a.login(OTHER, "", PASSWORD.into()).await,
            Err(Denied::Wait(_))
        ));
        assert!(a.login(IP, "", PASSWORD.into()).await.is_ok());
    }

    #[test]
    fn the_delay_grows_and_has_an_end() {
        let mut t = Throttle::default();
        let mut now = Instant::now();
        let mut last = Duration::ZERO;
        for _ in 0..40 {
            t.wrong(IP, now);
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
        t.right(IP);
        assert!(t.tries.is_empty());
        // Neighbours in one IPv6 network count as one; many networks do not fill the memory.
        t.wrong("2001:db8::1".parse().unwrap(), now);
        t.wrong("2001:db8::2".parse().unwrap(), now);
        assert_eq!(t.tries.len(), 1);
        for i in 0..5000u16 {
            t.wrong(Ipv6Addr::new(0x2001, i, 0, 0, 0, 0, 0, 1).into(), now);
        }
        assert!(t.tries.len() <= Throttle::ADDRESSES);
    }

    #[tokio::test]
    async fn sessions_can_be_ended_and_a_new_password_ends_all() {
        let dir = Dir::new();
        let (a, first) = ready(&dir).await;
        let second = a
            .login(IP, "Other\n browser", PASSWORD.into())
            .await
            .unwrap();
        let (one, two) = (a.session(&first).unwrap(), a.session(&second).unwrap());
        let list = a.list(&one.id);
        assert_eq!(list.len(), 2);
        assert_eq!(list.iter().filter(|s| s.current).count(), 1);
        assert_eq!(list[1].browser, "Other browser");

        let mut alive = two.alive.clone();
        assert!(a.end(&two.id));
        assert!(!a.end(&two.id));
        assert!(
            alive.changed().await.is_err(),
            "open connections must notice it"
        );
        assert!(a.session(&second).is_none());

        let wrong = a.change_password(IP, "", "not the old one".into(), "a new password".into());
        assert_eq!(wrong.await, Err(Denied::Wrong));
        let third = a
            .change_password(IP, "", PASSWORD.into(), "a new password".into())
            .await
            .unwrap();
        assert!(a.session(&first).is_none());
        assert!(a.session(&third).is_some());
        assert_eq!(a.login(IP, "", PASSWORD.into()).await, Err(Denied::Wrong));
        assert!(a.login(IP, "", "a new password".into()).await.is_ok());
    }

    #[tokio::test]
    async fn junk_cookies_find_nothing_and_sessions_are_limited() {
        let dir = Dir::new();
        let (a, first) = ready(&dir).await;
        for junk in ["", "x", &"0".repeat(64), &"é".repeat(32), &first[1..]] {
            assert!(a.session(junk).is_none());
        }
        for _ in 0..40 {
            a.inner().open(IP, "");
        }
        assert_eq!(a.list("").len(), SESSIONS_MAX);
    }

    #[test]
    fn old_sessions_end() {
        let mut inner = Inner {
            password: None,
            code: None,
            sessions: vec![],
            throttle: Throttle::default(),
        };
        inner.open(IP, "");
        let now = Instant::now();
        inner.prune(now + SESSION_IDLE - Duration::from_secs(5));
        assert_eq!(inner.sessions.len(), 1);
        inner.prune(now + SESSION_IDLE + Duration::from_secs(5));
        assert!(inner.sessions.is_empty());
    }
}
