//! Hands an update to the update role, which checks it. It comes from the browser, or from GitHub through another role when somebody chose a
//! version from the public list. This role only passes it on.

use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use axum::body::Body;
use futures_util::StreamExt;
use gluur_core::handoff::{self, FromWeb};
use gluur_update::link::Info;
use gluur_update::package::{Installed, Problem, SIZE_MAX};
use gluur_update::releases::{File, Kind, Wanted};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::{oneshot, watch};
use tokio::time::timeout;

/// Nothing comes from the browser for this long.
const QUIET: Duration = Duration::from_secs(20);
/// For the start of the role.
const START: Duration = Duration::from_secs(10);
/// For the role to store what it has, and to read a whole system back. A slow memory card may need a while.
const LAST: Duration = Duration::from_secs(300);
/// For one step of the role that gets an update. It gives up earlier.
const FETCH: Duration = Duration::from_secs(90);
/// If we still run so long after an update was installed, it was not started.
const RESTARTS: Duration = Duration::from_secs(240);
/// So long the screen of the device says that an update failed.
const SAID: Duration = Duration::from_secs(3600);

/// How long the note of a try that failed stays.
const NOTE: Duration = Duration::from_secs(1);
/// Beside the settings, while an update comes from GitHub. If it is still there after a start, the power was gone in between.
const FILE: &str = "fetch";

/// How far the update is that somebody chose from the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    List,
    /// How many percent are here.
    Download(u8),
    Check,
    Restart,
    /// And why.
    Failed(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Fetch {
    wanted: Wanted,
    step: Step,
}

pub struct Updates {
    /// The name of the board, for which an update must be.
    pub board: String,
    pub info: Info,
    control: Arc<UnixStream>,
    one: Arc<tokio::sync::Mutex<()>>,
    role: Mutex<Option<oneshot::Sender<UnixStream>>>,
    /// The way from the role that gets an update.
    source: Mutex<Option<oneshot::Sender<UnixStream>>>,
    fetch: Mutex<Option<Fetch>>,
    file: PathBuf,
    used: AtomicBool,
    /// The version or the system goes away with a restart, because it is not stored yet that it stays.
    trial: AtomicBool,
    /// While something is installed: how many percent of it are here.
    pub progress: watch::Sender<Option<u8>>,
    /// When the last update did not work.
    failed_at: Mutex<Option<Instant>>,
}

/// Says that nothing is installed any more, however it ended.
struct Going<'a>(&'a watch::Sender<Option<u8>>);

impl Drop for Going<'_> {
    fn drop(&mut self) {
        self.0.send_replace(None);
    }
}

/// Why there is no new version.
pub enum Failed {
    /// The answer of the role.
    Problem(Problem),
    /// Another update is going on, or the role did not start.
    Busy,
    /// Updates are not set up.
    Never,
}

impl Updates {
    pub fn new(
        folder: &std::path::Path,
        board: String,
        info: Info,
        control: Arc<UnixStream>,
    ) -> Self {
        let file = folder.join(FILE);
        let before = std::fs::read_to_string(&file).ok();
        let _ = std::fs::remove_file(&file);
        let wanted: Option<Wanted> = before.and_then(|t| t.parse().ok());
        // The power can also go after the last step, and before the note was removed.
        let runs = |w: &Wanted| running(&info, w.kind) == Some(w.version);
        let fetch = wanted.filter(|w| !runs(w)).map(|wanted| Fetch {
            wanted,
            step: Step::Failed("restart"),
        });
        let trial = AtomicBool::new(info.trial || info.system_trial);
        let came_back = fetch.is_some() || info.failed.is_some() || info.system_failed.is_some();
        Updates {
            source: Mutex::new(None),
            fetch: Mutex::new(fetch),
            file,
            board,
            info,
            control,
            one: Arc::default(),
            role: Mutex::new(None),
            used: AtomicBool::new(false),
            trial,
            progress: watch::channel(None).0,
            failed_at: Mutex::new(came_back.then(Instant::now)),
        }
    }

    fn tell(&self, message: &FromWeb) -> io::Result<()> {
        handoff::send_from_web(&*self.control, message)
    }

    /// The server has started cleanly, so a new version or system stays. Nobody has to come for that.
    pub fn started(&self) {
        if self.is_new() {
            let _ = self.tell(&FromWeb::Keep);
        }
    }

    /// Whether this is the first start of this version or system after an update, or after going back. That stays so until the server ends.
    pub fn is_new(&self) -> bool {
        self.info.trial || self.info.system_trial
    }

    /// It is stored that this version and this system stay. That we have asked for it is not enough: the card may refuse it.
    pub fn kept(&self) {
        self.trial.store(false, Ordering::Relaxed);
    }

    /// Whether a restart now would bring the version or the system before.
    pub fn is_on_trial(&self) -> bool {
        self.trial.load(Ordering::Relaxed)
    }

    /// Somebody who is logged in has the page open. Only a person makes the system the kept one that runs because the kept one does not start.
    pub fn used(&self) {
        if self.info.system_unchosen && !self.used.swap(true, Ordering::Relaxed) {
            crate::log("somebody uses this system, so it stays");
            let _ = self.tell(&FromWeb::Keep);
        }
    }

    /// Something is being installed, or what runs is still on trial. A restart of the device would be in the way.
    pub fn is_busy(&self) -> bool {
        self.is_on_trial() || self.one.try_lock().is_err()
    }

    /// Goes back to the version before. Everything ends a moment later.
    pub fn back(&self) -> Result<(), Failed> {
        if self.info.before.is_none() {
            return Err(Failed::Never);
        }
        self.tell(&FromWeb::Back).map_err(|_| Failed::Busy)
    }

    /// Goes back to the system before. The device restarts a moment later.
    pub fn system_back(&self) -> Result<(), Failed> {
        if self.info.system_before.is_none() {
            return Err(Failed::Never);
        }
        self.tell(&FromWeb::BackSystem).map_err(|_| Failed::Busy)
    }

    /// The connection to the role that we asked for.
    pub fn connected(&self, role: UnixStream) {
        arrives(&self.role, role);
    }

    /// The same for the one that gets an update.
    pub fn comes(&self, role: UnixStream) {
        arrives(&self.source, role);
    }

    async fn role(&self, only: Option<&Wanted>) -> Option<UnixStream> {
        self.link(&self.role, &FromWeb::Update(only.map(Wanted::to_string)))
            .await
    }

    async fn link(&self, place: &Waiting, ask: &FromWeb) -> Option<UnixStream> {
        let (tx, rx) = oneshot::channel();
        *place.lock().unwrap_or_else(PoisonError::into_inner) = Some(tx);
        self.tell(ask).ok()?;
        timeout(START, rx).await.ok()?.ok()
    }

    fn failed(&self, is: bool) {
        let at = is.then(Instant::now);
        *self
            .failed_at
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = at;
    }

    /// For the screen of the device: what became of an update from a browser. When another one is on its way, nothing was tried.
    pub fn note(&self, done: &Result<Installed, Failed>) {
        if !matches!(done, Err(Failed::Busy | Failed::Never)) {
            self.failed(done.is_err());
        }
    }

    pub fn failed_lately(&self) -> bool {
        let at = *self
            .failed_at
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        at.is_some_and(|t| t.elapsed() < SAID)
    }

    fn fetch_now(&self) -> std::sync::MutexGuard<'_, Option<Fetch>> {
        self.fetch.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn step(&self, step: Step) {
        self.failed(matches!(step, Step::Failed(_)));
        if let Some(f) = &mut *self.fetch_now() {
            f.step = step;
        }
    }

    /// For the page: the update that somebody chose from the list, or `null`.
    pub fn fetching(&self) -> Value {
        let Some(Fetch { wanted, step }) = *self.fetch_now() else {
            return Value::Null;
        };
        let (name, percent, why) = match step {
            Step::List => ("list", None, None),
            Step::Download(n) => ("download", Some(n), None),
            Step::Check => ("check", None, None),
            Step::Restart => ("restart", None, None),
            Step::Failed(why) => ("failed", None, Some(why)),
        };
        json!({ "kind": wanted.kind.name(), "version": wanted.version.to_string(), "step": name, "percent": percent, "why": why })
    }

    /// Whether somebody may get this version now. `None`: it is already on its way, because somebody else wanted the same.
    pub fn begin(&self, wanted: Wanted) -> Result<Option<Begun>, Failed> {
        if !self.info.possible {
            return Err(Failed::Never);
        }
        let running = running(&self.info, wanted.kind);
        let running = running.ok_or(Failed::Problem(Problem::Systems))?;
        // The list and the signature are checked later. This is only the quick answer.
        if wanted.version <= running {
            return Err(Failed::Problem(Problem::Old));
        }
        let mut fetch = self.fetch_now();
        if let Some(f) = &*fetch
            && !matches!(f.step, Step::Failed(_))
        {
            return if f.wanted == wanted {
                Ok(None)
            } else {
                Err(Failed::Busy)
            };
        }
        let one = self.one.clone().try_lock_owned();
        let one = one.map_err(|_| Failed::Busy)?;
        let step = Step::List;
        *fetch = Some(Fetch { wanted, step });
        Ok(Some(Begun { wanted, one }))
    }

    /// Gets it and installs it. It starts a moment later, and then everything here ends. This goes on when the browser is gone, and ends when
    /// the session of the person does.
    pub async fn fetch(&self, begun: Begun, alive: watch::Receiver<()>, log: impl Fn(&str)) {
        let Begun { wanted, one } = begun;
        if let Err(e) = crate::files::save(&self.file, wanted.to_string().as_bytes()) {
            crate::log(&format!("cannot store that an update comes: {e}"));
        }
        match self.get(&wanted, alive).await {
            Ok(()) => {
                let _ = std::fs::remove_file(&self.file);
                self.step(Step::Restart);
                log(&format!(
                    "installed {wanted} from GitHub, and it starts now"
                ));
                tokio::time::sleep(RESTARTS).await;
                self.progress.send_replace(None);
                self.step(Step::Failed("stays"));
            }
            Err(why) => {
                self.step(Step::Failed(why));
                log(&format!("did not get {wanted} from GitHub: {why}"));
                drop(one);
                // When the server ends, the other roles go first, and that looks like this too. Then the note must stay.
                tokio::time::sleep(NOTE).await;
                let now = *self.fetch_now();
                if now.is_none_or(|f| matches!(f.step, Step::Failed(_))) {
                    let _ = std::fs::remove_file(&self.file);
                }
            }
        }
    }

    async fn get(
        &self,
        wanted: &Wanted,
        mut alive: watch::Receiver<()>,
    ) -> Result<(), &'static str> {
        let ask = FromWeb::Fetch(wanted.to_string());
        let mut from = self.link(&self.source, &ask).await.ok_or("busy")?;
        let going = Going(&self.progress);
        let first = tokio::select! {
            l = line(&mut from) => l?,
            _ = alive.changed() => return Err("stopped"),
        };
        let words: Vec<&str> = first.split(' ').collect();
        let (size, sum) = match words[..] {
            ["ok", size, sum] => (size.parse().map_err(|_| "site")?, sum),
            _ => return Err(why(&first)),
        };
        // The role has checked this too.
        let file = File::new("x.update", size, sum).ok_or("site")?;
        self.step(Step::Download(0));
        self.progress.send_replace(Some(0));
        let second = tokio::select! {
            l = line(&mut from) => l?,
            _ = alive.changed() => return Err("stopped"),
        };
        if second != "data" {
            return Err(why(&second));
        }
        // Not earlier, because it waits only a short time for the first piece.
        let mut role = self.role(Some(wanted)).await.ok_or("busy")?;
        let mut part = vec![0; 65536];
        let (mut sum, mut left) = (Sha256::new(), file.size);
        while left > 0 {
            let most = part.len().min(usize::try_from(left).unwrap_or(usize::MAX));
            let n = tokio::select! {
                biased;
                _ = alive.changed() => return Err("stopped"),
                r = timeout(FETCH, from.read(&mut part[..most])) => r,
            };
            let n = n
                .ok()
                .and_then(Result::ok)
                .filter(|n| *n > 0)
                .ok_or("cut")?;
            sum.update(&part[..n]);
            left -= n as u64;
            // The last piece goes on only when all of it is right. Without it the role installs nothing.
            if left == 0 && crate::files::hex(&sum.finalize_reset()) != file.sha256 {
                return Err("sum");
            }
            if !matches!(timeout(LAST, role.write_all(&part[..n])).await, Ok(Ok(()))) {
                // It has refused the update. Its answer is still there.
                break;
            }
            let percent = ((file.size - left) * 100 / file.size) as u8;
            self.step(Step::Download(percent));
            let new = Some(percent);
            self.progress
                .send_if_modified(|p| std::mem::replace(p, new) != new);
        }
        if left == 0 {
            self.step(Step::Check);
        }
        match answer(role).await {
            Ok(_) => {
                // Until the end nobody should unplug the device.
                std::mem::forget(going);
                Ok(())
            }
            Err(f) => Err(f.word()),
        }
    }

    /// Installs an update. It starts a moment later, and then everything here ends.
    /// `length` is what the browser says about the size, and only the screen of the device shows something of that.
    pub async fn install(
        &self,
        body: Body,
        length: Option<u64>,
        mut alive: watch::Receiver<()>,
    ) -> Result<Installed, Failed> {
        let one = self.one.try_lock();
        let mut role = match one {
            Ok(_) if self.info.possible => self.role(None).await,
            _ => None,
        };
        let going = role.as_ref().map(|_| Going(&self.progress));
        let mut body = body.into_data_stream();
        let (mut total, mut refused) = (0, false);
        // Also when nobody takes it: the browser sends everything, and only then it hears the answer.
        loop {
            let next = tokio::select! {
                biased;
                _ = alive.changed() => None,
                r = timeout(QUIET, body.next()) => r.ok(),
            };
            match next {
                Some(Some(Ok(b))) => {
                    total += b.len() as u64;
                    if let (Some(_), Some(length)) = (&going, length.filter(|l| *l > 0)) {
                        let percent = Some((total * 100 / length).min(100) as u8);
                        self.progress.send_if_modified(|p| {
                            let new = *p != percent;
                            *p = percent;
                            new
                        });
                    }
                    if total > 2 * SIZE_MAX {
                        return Err(Failed::Problem(Problem::Form));
                    }
                    // The role may have refused already. Its answer is still there.
                    if let Some(r) = role.as_mut().filter(|_| !refused) {
                        let sent = timeout(LAST, r.write_all(&b)).await;
                        refused = !matches!(sent, Ok(Ok(())));
                    }
                }
                Some(None) => break,
                // Without the end of the data the role knows that something is missing.
                _ => return Err(Failed::Problem(Problem::Cut)),
            }
        }
        if !self.info.possible {
            return Err(Failed::Never);
        }
        let done = answer(role.ok_or(Failed::Busy)?).await;
        if done.is_ok() {
            // Everything ends a moment later, and until then nobody should unplug the device.
            std::mem::forget(going);
        }
        done
    }
}

/// Somebody waits here for a connection.
type Waiting = Mutex<Option<oneshot::Sender<UnixStream>>>;

fn arrives(place: &Waiting, role: UnixStream) {
    let waiting = place.lock().unwrap_or_else(PoisonError::into_inner).take();
    if let Some(w) = waiting {
        let _ = w.send(role);
    }
}

/// The right to get one update. Nobody else can install one until it is dropped.
pub struct Begun {
    wanted: Wanted,
    one: tokio::sync::OwnedMutexGuard<()>,
}

fn running(info: &Info, kind: Kind) -> Option<gluur_update::Version> {
    match kind {
        Kind::Server => Some(info.version),
        Kind::System => info.system,
    }
}

/// A short line from the role that gets an update.
async fn line(from: &mut (impl AsyncRead + Unpin)) -> Result<String, &'static str> {
    let read = async {
        let mut text = Vec::new();
        while text.len() < 200 {
            match from.read_u8().await.ok()? {
                b'\n' => return String::from_utf8(text).ok(),
                b => text.push(b),
            }
        }
        None
    };
    timeout(FETCH, read).await.ok().flatten().ok_or("cut")
}

/// The reason in a line, in our own words.
fn why(line: &str) -> &'static str {
    const ALL: [&str; 11] = [
        "network", "name", "clock", "site", "gone", "size", "cut", "unlisted", "no-file", "busy",
        "wait",
    ];
    let word = line.strip_prefix("no ").unwrap_or_default();
    ALL.into_iter().find(|w| *w == word).unwrap_or("site")
}

/// What the update role says at the end. This also tells it that nothing more comes.
async fn answer(mut role: UnixStream) -> Result<Installed, Failed> {
    let _ = role.shutdown().await;
    let mut answer = Vec::new();
    let _ = timeout(LAST, role.take(64).read_to_end(&mut answer)).await;
    match answer.split_first() {
        Some((0, what)) => installed(what).ok_or(Failed::Busy),
        Some((n, _)) => {
            let p = Problem::ALL.into_iter().find(|p| *p as u8 == *n);
            Err(p.map_or(Failed::Busy, Failed::Problem))
        }
        None => Err(Failed::Busy),
    }
}

impl Failed {
    /// Its name in the API.
    pub fn word(&self) -> &'static str {
        match self {
            Failed::Busy => "busy",
            Failed::Never => "no-updates",
            Failed::Problem(p) => match p {
                Problem::Form => "form",
                Problem::Signature => "signature",
                Problem::Board => "board",
                Problem::Old => "old",
                Problem::Damaged => "damaged",
                Problem::Cut => "cut",
                Problem::Full => "no-room",
                Problem::Storage => "storage",
                Problem::Systems => "no-systems",
                Problem::Large => "too-large",
                Problem::Trial => "trial",
                Problem::Written => "written",
                Problem::Other => "other-version",
            },
        }
    }
}

fn installed(answer: &[u8]) -> Option<Installed> {
    let (what, version) = std::str::from_utf8(answer).ok()?.split_once(' ')?;
    let version = version.parse().ok()?;
    match what {
        "server" => Some(Installed::Server(version)),
        "system" => Some(Installed::System(version)),
        _ => None,
    }
}
