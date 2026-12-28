//! Hands an update from the browser to the update role, which checks it. This role only passes it on.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::body::Body;
use futures_util::StreamExt;
use gluur_core::handoff::{self, FromWeb};
use gluur_update::link::Info;
use gluur_update::package::{Installed, Problem, SIZE_MAX};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::{oneshot, watch};
use tokio::time::timeout;

/// Nothing comes from the browser for this long.
const QUIET: Duration = Duration::from_secs(20);
/// For the start of the role.
const START: Duration = Duration::from_secs(10);
/// For the role to store what it has, and to read a whole system back. A slow memory card may need a while.
const LAST: Duration = Duration::from_secs(300);

pub struct Updates {
    /// The name of the board, for which an update must be.
    pub board: String,
    pub info: Info,
    control: Arc<UnixStream>,
    one: tokio::sync::Mutex<()>,
    role: Mutex<Option<oneshot::Sender<UnixStream>>>,
    used: AtomicBool,
    /// While something is installed: how many percent of it are here.
    pub progress: watch::Sender<Option<u8>>,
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
    pub fn new(board: String, info: Info, control: Arc<UnixStream>) -> Self {
        Updates {
            board,
            info,
            control,
            one: tokio::sync::Mutex::new(()),
            role: Mutex::new(None),
            used: AtomicBool::new(false),
            progress: watch::channel(None).0,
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

    /// Whether this is the first start of this version or system after an update, or after going back.
    pub fn is_new(&self) -> bool {
        self.info.trial || self.info.system_trial
    }

    /// Somebody who is logged in has the page open. Only a person makes the system the kept one that runs because the kept one does not start.
    pub fn used(&self) {
        if self.info.system_unchosen && !self.used.swap(true, Ordering::Relaxed) {
            crate::log("somebody uses this system, so it stays");
            let _ = self.tell(&FromWeb::Keep);
        }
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
        let waiting = self
            .role
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(w) = waiting {
            let _ = w.send(role);
        }
    }

    async fn role(&self) -> Option<UnixStream> {
        let (tx, rx) = oneshot::channel();
        *self.role.lock().unwrap_or_else(PoisonError::into_inner) = Some(tx);
        self.tell(&FromWeb::Update).ok()?;
        timeout(START, rx).await.ok()?.ok()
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
            Ok(_) if self.info.possible => self.role().await,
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
        let mut role = role.ok_or(Failed::Busy)?;
        let _ = role.shutdown().await;
        let mut answer = Vec::new();
        let _ = timeout(LAST, role.take(64).read_to_end(&mut answer)).await;
        match answer.split_first() {
            Some((0, what)) => {
                // Everything ends a moment later, and until then nobody should unplug the device.
                std::mem::forget(going);
                installed(what).ok_or(Failed::Busy)
            }
            Some((n, _)) => {
                let p = Problem::ALL.into_iter().find(|p| *p as u8 == *n);
                Err(p.map_or(Failed::Busy, Failed::Problem))
            }
            None => Err(Failed::Busy),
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
