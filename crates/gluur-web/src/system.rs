//! What the system around the server does for it: the clock, the name, SSH, and the password of `root`, which is the one of the first administrator.
//!
//! `auth.toml` says who that is and which hash `root` should have. The starting process says which one it has. [`keep`] makes both the same, and
//! when that is not possible, `root` gets no password. So an old password never stays, whatever went wrong in between: a power cut, a full
//! disk, or another version of the server that knew nothing about this.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use gluur_core::handoff::{self, FromWeb};
use gluur_core::ssh::Key;
use gluur_core::system::{Change, Mark, RootHash, State};
use sha_crypt::{Algorithm, Params, PasswordHasher, ShaCrypt};
use tokio::net::UnixStream;
use tokio::sync::{Mutex, MutexGuard, watch};
use tokio::time::{sleep, timeout};

use crate::App;
use crate::files::random;

/// See notes/ssh.md for how long this takes.
const ROUNDS: u32 = gluur_core::system::ROUNDS_MIN;
/// The program of the system may take 30 seconds, and may still be busy with the change before.
const ANSWER: Duration = Duration::from_secs(70);
/// When something did not work, it is tried again after this, and then after twice the time.
const AGAIN: Duration = Duration::from_secs(60);
const LONGEST: Duration = Duration::from_secs(3600);

/// Whether somebody could log in to the system with this password. The C library of the image, musl, takes 256 bytes, and we no more than that.
pub fn fits_root(password: &str) -> bool {
    password.len() <= crate::auth::PASSWORD_MAX && !password.contains('\0')
}

/// The password for the system. It takes long. `None` when it does not fit there.
pub fn root_hash(password: &str) -> Option<RootHash> {
    if !fits_root(password) {
        return None;
    }
    let how = ShaCrypt::new(Algorithm::Sha512Crypt, Params::new(ROUNDS).ok()?);
    // As text these are 16 letters.
    let made = how.hash_password_with_salt(password.as_bytes(), &random::<12>());
    RootHash::read(made.ok()?.as_str())
}

pub struct System {
    /// `None`: the system around us does not want this.
    control: Option<Arc<UnixStream>>,
    /// `None` until the starting process has said it.
    state: watch::Sender<Option<State>>,
    /// How many changes were asked for.
    turn: Mutex<u8>,
}

/// It did not work, and why is in the log.
#[derive(Debug, PartialEq, Eq)]
pub struct Failed;

/// Only one asks at a time.
pub struct Turn<'a> {
    system: &'a System,
    asked: MutexGuard<'a, u8>,
}

impl System {
    pub fn new(control: Option<Arc<UnixStream>>) -> Self {
        System {
            control,
            state: watch::Sender::new(None),
            turn: Mutex::new(0),
        }
    }

    pub fn is_possible(&self) -> bool {
        self.control.is_some()
    }

    pub fn state(&self) -> Option<State> {
        self.state.borrow().clone()
    }

    pub fn follow(&self) -> watch::Receiver<Option<State>> {
        self.state.subscribe()
    }

    pub fn told(&self, state: State) {
        self.state.send_replace(Some(state));
    }

    pub async fn turn(&self) -> Turn<'_> {
        let asked = self.turn.lock().await;
        Turn {
            system: self,
            asked,
        }
    }
}

impl Turn<'_> {
    pub async fn ask(&mut self, change: Change) -> Result<State, Failed> {
        let control = self.system.control.as_ref().ok_or(Failed)?;
        let mut state = self.system.state.subscribe();
        let sent: io::Result<()> =
            handoff::send_from_web(&**control, &FromWeb::System(change.clone()));
        sent.map_err(|_| Failed)?;
        *self.asked = self.asked.wrapping_add(1);
        let mine = *self.asked;
        let answer = state.wait_for(|s| s.as_ref().is_some_and(|s| s.done == mine));
        let answer = timeout(ANSWER, answer).await.map_err(|_| Failed)?;
        let answer = answer.map_err(|_| Failed)?.clone().ok_or(Failed)?;
        let is = match &change {
            Change::SshOn => answer.ssh,
            Change::SshOff => !answer.ssh,
            Change::Root(hash) => answer.root == Some(hash.mark()),
            Change::Locked => answer.root.is_none(),
            Change::Add(new) => new.iter().all(|k| answer.keys.iter().any(|a| a.is_same(k))),
            Change::Remove(key) => !answer.keys.iter().any(|a| a.is_same(key)),
            Change::Clock(settings) => answer.clock == *settings,
            // The system decides whether it takes them, and the drive restarts the device.
            Change::Now(_) | Change::DriveMinutes(_) | Change::DriveOpen => true,
            // It takes longer than anybody waits here. The card says how it goes on.
            Change::Card(_) => true,
            Change::Name(name) => answer.naming.chosen == *name,
            // The system takes the wish away when it does not follow it.
            Change::Reset { .. } => answer.resets,
        };
        (is && answer.works).then_some(answer).ok_or(Failed)
    }

    /// Gives `root` the password that it should have, or none.
    pub async fn settle(&mut self, app: &App) -> Result<(), Failed> {
        while let Some(change) = self.system.state().and_then(|s| app.auth.root_step(s.root)) {
            let lock = change == Change::Locked;
            if lock {
                self.nobody_left(None).await;
            }
            if self.ask(change).await.is_err() {
                if lock {
                    return Err(Failed);
                }
                crate::log("root did not get the new password, so it gets none");
                app.auth.root_failed();
                // The system may have taken it all the same.
                self.nobody_left(None).await;
                self.ask(Change::Locked).await?;
            }
        }
        self.nobody_left(self.system.state().and_then(|s| s.root))
            .await;
        Ok(())
    }

    /// With neither a key nor a password of `root`, SSH is of no use to anybody, and the system calls it a mistake.
    async fn nobody_left(&mut self, root: Option<Mark>) {
        let ssh = self.system.state().filter(|s| s.ssh && !s.has_key());
        if ssh.is_some() && root.is_none() {
            crate::log(
                "SSH goes off, because nobody could log in: there is no key, and root has no password",
            );
            let _ = self.ask(Change::SshOff).await;
        }
    }

    /// Removes a key. If nobody could log in after that, SSH goes off first: the system calls the other order a mistake.
    pub async fn remove_key(&mut self, key: Key) -> Result<(), Failed> {
        let last = self.system.state().is_some_and(|s| {
            s.ssh && s.root.is_none() && !s.built_in && s.keys.iter().all(|k| k.is_same(&key))
        });
        if last {
            crate::log("SSH goes off with its last key, because root has no password");
            self.ask(Change::SshOff).await?;
        }
        self.ask(Change::Remove(key)).await.map(|_| ())
    }

    /// When SSH cannot be turned on, it must not come on later either.
    pub async fn ssh(&mut self, on: bool) -> Result<(), Failed> {
        if !on {
            return self.ask(Change::SshOff).await.map(|_| ());
        }
        let result = self.ask(Change::SshOn).await;
        if result.is_err() {
            let _ = self.ask(Change::SshOff).await;
        }
        result.map(|_| ())
    }

    /// Tells the system once more what is there already.
    async fn repeat(&mut self) -> Result<(), Failed> {
        let state = self.system.state().ok_or(Failed)?;
        let change = match state {
            State { root: None, .. } => Change::Locked,
            State { ssh: true, .. } => Change::SshOn,
            _ => Change::SshOff,
        };
        self.ask(change).await.map(|_| ())
    }
}

/// Follows the users and the system for ever.
pub async fn keep(app: Arc<App>) {
    let system = &app.system;
    if !system.is_possible() {
        return;
    }
    let mut state = system.state.subscribe();
    let mut root = app.auth.root_changes();
    let mut pause = AGAIN;
    loop {
        root.borrow_and_update();
        let mut turn = system.turn().await;
        let settled = turn.settle(&app).await;
        drop(turn);
        state.borrow_and_update();
        if settled.is_ok() && system.state().is_none_or(|s| s.works) {
            pause = AGAIN;
            tokio::select! {
                _ = root.changed() => {}
                _ = state.changed() => {}
            }
            continue;
        }
        tokio::select! {
            _ = root.changed() => continue,
            () = sleep(pause) => {}
        }
        pause = (2 * pause).min(LONGEST);
        let mut turn = system.turn().await;
        if settled.is_err() || system.state().is_some_and(|s| !s.works) {
            let _ = turn.repeat().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hash_has_the_form_that_the_system_takes() {
        let (a, b) = (root_hash("a good password"), root_hash("a good password"));
        let (a, b) = (a.unwrap(), b.unwrap());
        assert_ne!(a.mark(), b.mark());
        assert!(a.text().starts_with("$6$rounds=100000$"));
        assert!(root_hash("a good\0password").is_none());
        assert!(root_hash(&"\u{1f511}".repeat(65)).is_none());
    }
}
