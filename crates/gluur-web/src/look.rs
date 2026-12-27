//! The check for updates that the device does by itself, once a day, if an owner has turned it on.
//!
//! This role cannot make connections. It only says when it is time, and another role that exists just for that reads the list. While this is
//! off, nobody asks, and that role does not exist.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gluur_core::handoff::{self, FromWeb};
use gluur_update::link::Info;
use gluur_update::releases::{Kind, Release, Running};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;
use tokio::net::UnixStream;
use tokio::sync::{mpsc, watch};
use tokio::time::{Instant, sleep, timeout};

use crate::files;

const FILE: &str = "look.toml";
/// The role gives up earlier.
const LAST: Duration = Duration::from_secs(90);

/// An hour, or less in tests.
pub const HOUR: Duration = Duration::from_secs(3600);

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct State {
    on: bool,
    /// When a check worked last, in seconds since 1970.
    worked: Option<u64>,
    /// What it found, as text.
    found: Vec<String>,
}

pub struct Look {
    file: PathBuf,
    info: Info,
    hour: Duration,
    control: Arc<UnixStream>,
    state: Mutex<State>,
    on: watch::Sender<bool>,
    links: mpsc::Sender<UnixStream>,
}

fn clock() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0, |d| d.as_secs())
}

/// A random time between these two.
fn between(least: Duration, most: Duration) -> Duration {
    let share = f64::from(u32::from_le_bytes(files::random())) / f64::from(u32::MAX);
    least + most.saturating_sub(least).mul_f64(share)
}

impl Look {
    /// The receiver is for [`Look::run`]. A file that nobody can read counts as off.
    pub fn load(
        folder: &Path,
        info: Info,
        hour: Duration,
        control: Arc<UnixStream>,
    ) -> (Self, mpsc::Receiver<UnixStream>) {
        let file = folder.join(FILE);
        let text = std::fs::read(&file).unwrap_or_default();
        let state: State = toml::from_slice(&text).unwrap_or_default();
        let (links, new) = mpsc::channel(1);
        let look = Look {
            file,
            info,
            hour,
            control,
            on: watch::channel(state.on && info.possible).0,
            state: Mutex::new(state),
            links,
        };
        (look, new)
    }

    fn change(&self, f: impl FnOnce(&mut State)) -> std::io::Result<()> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let mut new = state.clone();
        f(&mut new);
        if new != *state {
            let text = toml::to_string(&new).map_err(std::io::Error::other)?;
            files::save(&self.file, text.as_bytes())?;
            *state = new;
        }
        Ok(())
    }

    pub fn is_possible(&self) -> bool {
        self.info.possible
    }

    /// `false`: updates are not possible here.
    pub fn set(&self, on: bool) -> std::io::Result<bool> {
        if on && !self.info.possible {
            return Ok(false);
        }
        let turn = || self.on.send_if_modified(|o| std::mem::replace(o, on) != on);
        // Off counts at once, also when the card cannot store it.
        if !on {
            turn();
        }
        self.change(|s| {
            s.on = on;
            // What was found long ago says nothing.
            if !on {
                (s.worked, s.found) = (None, Vec::new());
            }
        })?;
        turn();
        Ok(true)
    }

    /// For the page. An update that was installed since then is no longer news.
    pub fn show(&self) -> Value {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Running {
            server: self.info.version,
            system: self.info.system,
        };
        let found = state.found.iter().filter_map(|t| t.parse::<Release>().ok());
        let found: Vec<_> = found
            .filter(|r| r.is_new(&now))
            .map(|r| {
                let kind = match r.kind {
                    Kind::Server => "server",
                    Kind::System => "system",
                };
                json!({ "kind": kind, "version": r.version.to_string(), "server": r.server.to_string() })
            })
            .collect();
        // Also right when it could not be stored.
        json!({ "on": *self.on.borrow(), "worked": state.worked, "found": found })
    }

    /// The connection to the role that we asked for.
    pub fn connected(&self, role: UnixStream) {
        // Somebody may have turned this off since then. Without the link it ends.
        if *self.on.borrow() {
            let _ = self.links.try_send(role);
        }
    }

    /// How long to wait after a start. A device that starts often must not ask each time.
    fn first(&self) -> Duration {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let ago = state.worked.and_then(|w| clock().checked_sub(w));
        let ago = ago.map_or(Duration::MAX, Duration::from_secs);
        let soon = between(self.hour / 60, self.hour / 2);
        self.day().saturating_sub(ago).max(soon)
    }

    /// About a day, and each time a bit different, so that not all devices ask at the same moment.
    fn day(&self) -> Duration {
        between(self.hour * 20, self.hour * 28)
    }

    /// Runs for ever.
    pub async fn run(&self, mut links: mpsc::Receiver<UnixStream>) {
        let mut on = self.on.subscribe();
        let mut wait = self.first();
        let mut asked: Option<Instant> = None;
        let mut is_new = false;
        loop {
            if !*on.borrow_and_update() {
                if on.changed().await.is_err() {
                    return;
                }
                is_new = true;
                continue;
            }
            if std::mem::take(&mut is_new) {
                // Somebody has just turned it on and may wait for that. But the starting process allows a look only every few minutes.
                let soon = between(self.hour / 3600, self.hour / 360);
                let seldom = asked.map(|a| (self.hour / 12).saturating_sub(a.elapsed()));
                wait = soon + seldom.unwrap_or_default();
            }
            tokio::select! {
                () = sleep(wait) => {}
                _ = on.changed() => {
                    is_new = true;
                    continue;
                }
            }
            asked = Some(Instant::now());
            // Whatever is still there is an answer to an older question.
            while links.try_recv().is_ok() {}
            let answer = tokio::select! {
                a = timeout(LAST, self.ask(&mut links)) => a.ok().flatten(),
                // The role ends by itself when we close the link.
                _ = on.changed() => {
                    is_new = true;
                    continue;
                }
            };
            let done = answer.map(|found| {
                self.change(|s| {
                    if s.on {
                        (s.worked, s.found) = (Some(clock()), found);
                    }
                })
            });
            if let Some(Err(e)) = &done {
                crate::log(&format!(
                    "cannot store what the check for updates found: {e}"
                ));
            }
            wait = match done {
                Some(_) => self.day(),
                None => between(self.hour, self.hour * 4),
            };
        }
    }

    /// `None`: it did not work this time.
    async fn ask(&self, links: &mut mpsc::Receiver<UnixStream>) -> Option<Vec<String>> {
        handoff::send_from_web(&*self.control, &FromWeb::Look).ok()?;
        let role = links.recv().await?;
        let mut text = String::new();
        role.take(1024).read_to_string(&mut text).await.ok()?;
        // Without the first word it has ended too early.
        let text = text.strip_prefix("ok\n")?;
        let all: Option<Vec<Release>> = text.lines().map(|l| l.parse().ok()).collect();
        let all = all.filter(|a| a.len() <= 2)?;
        Some(all.iter().map(Release::to_string).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn look(folder: &Path, possible: bool) -> Look {
        let (a, _b) = UnixStream::pair().unwrap();
        let info = Info {
            version: "1.0.0".parse().unwrap(),
            possible,
            ..Info::default()
        };
        Look::load(folder, info, HOUR, Arc::new(a)).0
    }

    #[tokio::test]
    async fn it_is_off_until_somebody_wants_it() {
        let dir = std::env::temp_dir().join(format!("gluur-look-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for text in ["", "on = 1", "on = true, x", "\0"] {
            std::fs::write(dir.join(FILE), text).unwrap();
            assert!(!*look(&dir, true).on.borrow(), "{text:?}");
        }
        let l = look(&dir, true);
        assert!(l.set(true).unwrap());
        l.change(|s| {
            s.worked = Some(clock());
            s.found = ["server 1.0.1", "server 0.9.0", "system 2.0.0 2.0.0", "junk"]
                .map(str::to_owned)
                .to_vec();
        })
        .unwrap();
        // It is remembered, but only what is new for this version is shown.
        let l = look(&dir, true);
        assert!(*l.on.borrow());
        let one = json!([{ "kind": "server", "version": "1.0.1", "server": "1.0.1" }]);
        assert_eq!(l.show()["found"], one);
        // It has just worked, so the next one is a day later, also after a restart.
        assert!(l.first() > 19 * HOUR && l.first() <= 28 * HOUR);
        l.change(|s| s.worked = Some(clock() - 100 * 3600)).unwrap();
        assert!(l.first() >= HOUR / 60 && l.first() <= HOUR / 2);
        // The clock was wrong then.
        l.change(|s| s.worked = Some(clock() + 100 * 3600)).unwrap();
        assert!(l.first() <= HOUR / 2);
        assert!(l.set(false).unwrap());
        assert_eq!(
            l.show(),
            json!({ "on": false, "worked": null, "found": [] })
        );
        // Off counts also when it cannot be stored. Otherwise the owner's no would not count.
        let mut l = look(&dir, true);
        l.set(true).unwrap();
        l.file = dir.join("none/look.toml");
        assert!(l.set(false).is_err());
        assert_eq!((*l.on.borrow(), &l.show()["on"]), (false, &json!(false)));
        look(&dir, true).set(false).unwrap();
        // Without updates it is never on.
        assert!(!look(&dir, false).set(true).unwrap());
        look(&dir, true).set(true).unwrap();
        assert!(!*look(&dir, false).on.borrow());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
