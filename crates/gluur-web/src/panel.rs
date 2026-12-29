//! The tiny screen on the device: tells its role what it may show, and remembers after which time it turns off.
//!
//! Only counts and states go to that role, and never the name of a user. From a touch screen it takes the wish to press a button of the
//! attached computer, if an administrator has allowed that.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gluur_core::link::{Inbox, encode};
use gluur_core::power::Computer;
use gluur_core::screen::{Dark, FromScreen, Keys, Seen, Setup, monotonic};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, watch};

use crate::App;
use crate::files;
use crate::hub::ToHub;
use crate::import::{SCREEN, SCREEN_KEYS, dark_text, keys_text};

/// Whether there is a user can change without a message, so look from time to time.
const LOOK: Duration = Duration::from_secs(1);

/// Milliseconds.
const LATE: u64 = 1500;

pub struct Panel {
    file: PathBuf,
    keys_file: PathBuf,
    /// The board has such a screen.
    possible: bool,
    /// With a button that wakes it.
    pub button: bool,
    /// People can touch it.
    pub touch: bool,
    /// The same, and the board has power control.
    pub can_press: bool,
    keys: watch::Sender<bool>,
    dark: watch::Sender<Dark>,
    /// `None`: it has not said yet.
    works: watch::Sender<Option<bool>>,
    /// Numbers that only have to change.
    logins: watch::Sender<u8>,
    wanted: watch::Sender<u8>,
    links: mpsc::Sender<UnixStream>,
}

impl Panel {
    /// The receiver is for [`run`]. Anything in the file that we do not know counts as no choice.
    pub fn load(
        folder: &Path,
        possible: bool,
        button: bool,
        touch: bool,
        has_power: bool,
    ) -> (Self, mpsc::Receiver<UnixStream>) {
        let keys_file = folder.join(SCREEN_KEYS);
        let can_press = touch && has_power;
        // Off is the safe side.
        let keys = std::fs::read_to_string(&keys_file).is_ok_and(|t| t.trim() == "on");
        let file = folder.join(SCREEN);
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        let dark = text.trim().parse().ok().and_then(Dark::from_minutes);
        let (links, new) = mpsc::channel(4);
        let panel = Panel {
            file,
            possible,
            button,
            touch,
            can_press,
            keys_file,
            keys: watch::channel(keys && can_press).0,
            dark: watch::channel(dark.unwrap_or_default()).0,
            works: watch::channel(None).0,
            logins: watch::channel(0).0,
            wanted: watch::channel(0).0,
            links,
        };
        (panel, new)
    }

    pub fn is_possible(&self) -> bool {
        self.possible
    }

    pub fn dark(&self) -> Dark {
        *self.dark.borrow()
    }

    /// Whether somebody at the device may press the buttons of the attached computer.
    pub fn may_press(&self) -> bool {
        *self.keys.borrow()
    }

    pub fn allow_press(&self, on: bool) -> io::Result<()> {
        files::save(&self.keys_file, keys_text(on).as_bytes())?;
        self.keys.send_replace(on);
        Ok(())
    }

    pub fn works(&self) -> Option<bool> {
        *self.works.borrow()
    }

    pub fn set(&self, dark: Dark) -> io::Result<()> {
        files::save(&self.file, dark_text(dark).as_bytes())?;
        self.dark.send_replace(dark);
        Ok(())
    }

    /// Somebody has logged in. A person at the device may want to know that.
    pub fn login(&self) {
        self.logins.send_modify(|n| *n = n.wrapping_add(1));
    }

    /// Turns the screen on for the time in the settings.
    pub fn turn_on(&self) {
        self.wanted.send_modify(|n| *n = n.wrapping_add(1));
    }

    /// A new link. If it cannot be taken now, the role goes on without us.
    pub fn connected(&self, role: UnixStream) {
        let _ = self.links.try_send(role);
    }
}

/// Without the time that somebody has control, which always changes.
#[derive(Clone, PartialEq)]
struct Now {
    seen: Seen,
    control: Option<Instant>,
}

fn now(app: &App) -> Now {
    let setup = match (app.auth.closed(), app.auth.needs_setup()) {
        (Some(_), _) => Setup::Closed,
        (None, true) => Setup::Open,
        (None, false) => Setup::Done,
    };
    let used = *app.used.borrow();
    let (power, ready) = {
        let desk = app.desk.borrow();
        (desk.power, desk.ready)
    };
    let may = app.panel.may_press() && ready;
    let seen = Seen {
        setup,
        signal: app.screen.borrow().signal,
        computer: power.map_or(Computer::Unknown, |p| p.computer),
        viewers: used.viewers,
        control: None,
        taken: used.taken,
        dark: app.panel.dark(),
        keys: power.filter(|_| may).map_or(Keys::NONE, |p| Keys {
            power: p.power,
            reset: p.reset,
        }),
        update: *app.updates.progress.borrow(),
        failed: app.updates.failed_lately(),
        logins: *app.panel.logins.borrow(),
        wanted: *app.panel.wanted.borrow(),
    };
    Now {
        seen,
        control: used.control,
    }
}

/// Keeps the role up to date, as fast as it reads. Nothing else waits for that.
pub async fn run(app: Arc<App>, mut links: mpsc::Receiver<UnixStream>) {
    let Some(mut link) = links.recv().await else {
        return;
    };
    loop {
        tokio::select! {
            _ = talk(&app, link) => {
                app.panel.works.send_replace(None);
                match links.recv().await {
                    Some(l) => link = l,
                    None => return,
                }
            }
            l = links.recv() => match l {
                Some(l) => link = l,
                None => return,
            }
        }
    }
}

/// Until the link breaks.
async fn talk(app: &App, link: UnixStream) -> io::Result<()> {
    let (mut from, mut to) = link.into_split();
    let tell = async {
        let (mut screen, mut desk) = (app.screen.clone(), app.desk.clone());
        let (mut used, mut dark) = (app.used.clone(), app.panel.dark.subscribe());
        let (mut keys, mut update) = (app.panel.keys.subscribe(), app.updates.progress.subscribe());
        let (mut logins, mut wanted) = (app.panel.logins.subscribe(), app.panel.wanted.subscribe());
        let mut told = None;
        let mut out = Vec::new();
        loop {
            let new = now(app);
            if told.as_ref() != Some(&new) {
                let seconds = |t: Instant| t.elapsed().as_secs().try_into().unwrap_or(u32::MAX);
                let seen = Seen {
                    control: new.control.map(seconds),
                    ..new.seen
                };
                out.clear();
                encode(&seen, &mut out);
                to.write_all(&out).await?;
                told = Some(new);
            }
            tokio::select! {
                Ok(()) = screen.changed() => {}
                Ok(()) = desk.changed() => {}
                Ok(()) = used.changed() => {}
                Ok(()) = dark.changed() => {}
                Ok(()) = keys.changed() => {}
                Ok(()) = update.changed() => {}
                Ok(()) = logins.changed() => {}
                Ok(()) = wanted.changed() => {}
                () = tokio::time::sleep(LOOK) => {}
            }
        }
    };
    let hear = async {
        let mut inbox = Inbox::<FromScreen>::default();
        loop {
            while let Some(message) = inbox.next().map_err(io::Error::other)? {
                match message {
                    FromScreen::Works(works) => {
                        app.panel.works.send_replace(Some(works));
                    }
                    // The other side checks this too, but only we know what counts now.
                    // A press that comes some time later is worse than none.
                    FromScreen::Press { at, .. } if monotonic().abs_diff(at) > LATE => {
                        crate::log("a press at the device came too late");
                    }
                    FromScreen::Press { press, .. } if now(app).seen.keys.allows(press) => {
                        crate::log(&format!(
                            "somebody at the device asks for a {press:?} press"
                        ));
                        let _ = app.hub.send(ToHub::PressHere(press)).await;
                    }
                    FromScreen::Press { .. } => {
                        crate::log("a press at the device was refused: it is not allowed");
                    }
                }
            }
            if from.read_buf(inbox.space()).await? == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
        }
    };
    tokio::select! {
        r = tell => r,
        r = hear => r,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_time_is_remembered_and_junk_is_no_choice() {
        let folder = std::env::temp_dir().join(files::hex(&files::random::<8>()));
        std::fs::create_dir(&folder).unwrap();
        let load = || Panel::load(&folder, true, true, true, true).0;
        assert_eq!(load().dark(), Dark::Five);
        for d in Dark::ALL {
            load().set(d).unwrap();
            assert_eq!(load().dark(), d);
        }
        for junk in ["2", "-1", "x", ""] {
            std::fs::write(folder.join(SCREEN), junk).unwrap();
            assert_eq!(load().dark(), Dark::Five, "{junk:?}");
        }
        assert!(!load().may_press());
        load().allow_press(true).unwrap();
        assert!(load().may_press());
        // Another board that cannot do it.
        assert!(!Panel::load(&folder, true, true, true, false).0.may_press());
        std::fs::write(folder.join(SCREEN_KEYS), "yes").unwrap();
        assert!(!load().may_press());
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
