//! The tiny screen on the device: tells its role what it may show, and remembers after which time it turns off.
//!
//! Only counts and states go to that role, and never the name of a user. From a touch screen it takes the wish to press a button of the
//! attached computer, if an administrator has allowed that.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gluur_core::card;
use gluur_core::link::{Inbox, encode};
use gluur_core::power::Computer;
use gluur_core::screen::{
    Dark, Facts, FromScreen, Keys, Main, Seen, Setup, Space, ToScreen, monotonic,
};
use gluur_core::video::Signal;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, watch};

use crate::App;
use crate::files;
use crate::hub::{Screen, ToHub};
use crate::import::{
    SCREEN, SCREEN_KEYS, SCREEN_LIVE, SCREEN_MAIN, SCREEN_TURN, dark_text, keys_text,
};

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
    turn_file: PathBuf,
    /// In quarters clockwise.
    turn: watch::Sender<u8>,
    main: watch::Sender<Main>,
    /// It may show the picture of the attached computer.
    live: watch::Sender<bool>,
    /// The room that it has for that now.
    room: watch::Sender<Option<(u16, u16)>>,
    /// For the free space in it.
    folder: PathBuf,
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
        let turn_file = folder.join(SCREEN_TURN);
        let turn = std::fs::read_to_string(&turn_file).unwrap_or_default();
        let turn = turn.trim().parse().ok().and_then(quarters);
        let main = std::fs::read_to_string(folder.join(SCREEN_MAIN)).unwrap_or_default();
        // Off is the safe side.
        let live = std::fs::read_to_string(folder.join(SCREEN_LIVE));
        let live = touch && live.is_ok_and(|t| t.trim() == "on");
        let mains = mains(touch);
        let main = mains.iter().find(|m| m.name() == main.trim());
        let (links, new) = mpsc::channel(4);
        let panel = Panel {
            file,
            turn_file,
            turn: watch::channel(turn.unwrap_or(0)).0,
            main: watch::channel(*main.unwrap_or(&mains[0])).0,
            live: watch::channel(live).0,
            room: watch::channel(None).0,
            folder: folder.to_owned(),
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

    /// In degrees clockwise.
    pub fn turned(&self) -> u16 {
        90 * u16::from(*self.turn.borrow())
    }

    pub fn turn(&self, quarters: u8) -> io::Result<()> {
        files::save(
            &self.turn_file,
            format!("{}\n", 90 * u16::from(quarters)).as_bytes(),
        )?;
        self.turn.send_replace(quarters);
        Ok(())
    }

    /// The pages that can come first.
    pub fn mains(&self) -> &'static [Main] {
        mains(self.touch)
    }

    pub fn main(&self) -> Main {
        *self.main.borrow()
    }

    pub fn set_main(&self, main: Main) -> io::Result<()> {
        let text = format!("{}\n", main.name());
        files::save(&self.folder.join(SCREEN_MAIN), text.as_bytes())?;
        self.main.send_replace(main);
        Ok(())
    }

    /// Whether people at the device may see what the attached computer shows.
    pub fn is_live(&self) -> bool {
        *self.live.borrow()
    }

    pub fn set_live(&self, on: bool) -> io::Result<()> {
        files::save(&self.folder.join(SCREEN_LIVE), keys_text(on).as_bytes())?;
        self.live.send_replace(on);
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

/// All screens that people can touch have colours.
fn mains(touch: bool) -> &'static [Main] {
    if touch { Main::COLORS } else { Main::TINY }
}

/// From degrees.
pub fn quarters(degrees: u16) -> Option<u8> {
    (degrees < 360 && degrees.is_multiple_of(90)).then_some((degrees / 90) as u8)
}

/// How often the free space is looked at.
const SPACE: Duration = Duration::from_secs(10);

/// The free space for the images and for the settings.
#[derive(Default)]
struct Spaces {
    images: Option<Space>,
    settings: Option<Space>,
}

/// It can take long if a card is broken, so it must not run beside the video.
fn spaces(images: Option<PathBuf>, settings: PathBuf, on: Option<card::Place>) -> Spaces {
    let of = |p: PathBuf, card| {
        let s = rustix::fs::statvfs(&p).ok()?;
        let size = |blocks: u64| {
            u32::try_from(blocks.saturating_mul(s.f_frsize) / 1_000_000).unwrap_or(u32::MAX)
        };
        Some(Space {
            card,
            free: size(s.f_bavail),
            all: size(s.f_blocks),
        })
    };
    let card = match on {
        Some(card::Place::Card) => Some(true),
        Some(card::Place::Device) => Some(false),
        _ => None,
    };
    Spaces {
        images: images.and_then(|p| of(p, card)),
        // They are never on a card if there is another place.
        settings: of(settings, on.map(|_| false)),
    }
}

/// What the video did since the last time.
struct Count {
    at: Instant,
    pictures: u64,
    bytes: u64,
}

fn facts(app: &App, before: &mut Count, spaces: &Spaces) -> Facts {
    let (pictures, bytes) = app.made.get();
    let now = Instant::now();
    let time = now.saturating_duration_since(before.at).as_millis().max(1) as u64;
    let rate = |new: u64, old: u64, of: u64| (new.saturating_sub(old) * of + time / 2) / time;
    let made = (
        rate(pictures, before.pictures, 1000),
        rate(bytes, before.bytes, 8),
    );
    *before = Count {
        at: now,
        pictures,
        bytes,
    };
    let desk = app.desk.borrow();
    let drive = desk.drive.as_ref().and_then(|d| d.inserted.as_ref());
    Facts {
        pictures: made.0.try_into().unwrap_or(u16::MAX),
        kilobits: made.1.try_into().unwrap_or(u32::MAX),
        usb: desk.usb,
        locks: desk.locks,
        images: spaces.images,
        settings: spaces.settings,
        drive: drive.map_or(String::new(), |(i, _)| i.name().to_owned()),
    }
}

/// Without the time that somebody has control, which always changes.
#[derive(Clone, PartialEq)]
struct Now {
    seen: Seen,
    control: Option<Instant>,
}

/// The display says what the computer sends, not how many of these pictures somebody chose for the page.
fn shown(screen: Screen) -> Signal {
    match screen.signal {
        Signal::Active { width, height, .. } if screen.sent > 0 => Signal::Active {
            width,
            height,
            fps: screen.sent,
        },
        s => s,
    }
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
    let signal = shown(*app.screen.borrow());
    let seen = Seen {
        setup,
        signal,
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
                app.panel.room.send_replace(None);
                let _ = app.hub.send(ToHub::Small(None)).await;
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
        let mut turn = app.panel.turn.subscribe();
        let mut main = app.panel.main.subscribe();
        let (mut live, mut room) = (app.panel.live.subscribe(), app.panel.room.subscribe());
        let mut small = app.small.clone();
        small.mark_unchanged();
        let mut told_room = None;
        let mut told = None;
        let mut told_main = None;
        let mut told_turn = None;
        let mut told_facts = None;
        let (pictures, bytes) = app.made.get();
        let mut count = Count {
            at: Instant::now(),
            pictures,
            bytes,
        };
        let mut space = Spaces::default();
        let mut looked: Option<Instant> = None;
        let mut out = Vec::new();
        loop {
            let quarters = *turn.borrow_and_update();
            if told_turn != Some(quarters) {
                out.clear();
                encode(&ToScreen::Turn(quarters), &mut out);
                to.write_all(&out).await?;
                told_turn = Some(quarters);
            }
            let first = *main.borrow_and_update();
            if told_main != Some(first) {
                out.clear();
                encode(&ToScreen::Main(first), &mut out);
                to.write_all(&out).await?;
                told_main = Some(first);
            }
            let may = *live.borrow_and_update();
            let here = room.borrow_and_update().filter(|_| may);
            if told_room != here {
                // This also takes the last picture away.
                let _ = app.hub.send(ToHub::Small(here)).await;
                told_room = here;
            }
            if small.has_changed().unwrap_or(false) {
                let new = small.borrow_and_update().clone();
                let new = new.filter(|_| here.is_some()).map(Arc::unwrap_or_clone);
                out.clear();
                encode(&ToScreen::Small(new), &mut out);
                to.write_all(&out).await?;
            }
            if app.panel.touch && (told_facts.is_none() || count.at.elapsed() >= LOOK) {
                if looked.is_none_or(|t| t.elapsed() >= SPACE) {
                    let images = app.images.place();
                    let settings = app.panel.folder.clone();
                    let on = app.system.state().and_then(|s| s.card).map(|c| c.on);
                    let look = tokio::task::spawn_blocking(move || spaces(images, settings, on));
                    space = look.await.unwrap_or_default();
                    looked = Some(Instant::now());
                }
                let new = facts(app, &mut count, &space);
                if told_facts.as_ref() != Some(&new) {
                    out.clear();
                    encode(&ToScreen::Facts(new.clone()), &mut out);
                    to.write_all(&out).await?;
                    told_facts = Some(new);
                }
            }
            let new = now(app);
            if told.as_ref() != Some(&new) {
                let seconds = |t: Instant| t.elapsed().as_secs().try_into().unwrap_or(u32::MAX);
                let seen = Seen {
                    control: new.control.map(seconds),
                    ..new.seen
                };
                out.clear();
                encode(&ToScreen::Seen(seen), &mut out);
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
                Ok(()) = turn.changed() => {}
                Ok(()) = main.changed() => {}
                Ok(()) = live.changed() => {}
                Ok(()) = room.changed() => {}
                Ok(()) = small.changed() => small.mark_changed(),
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
                    FromScreen::Small(room) => {
                        app.panel.room.send_replace(room);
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
    fn the_display_says_what_the_computer_sends() {
        let active = |fps| Signal::Active {
            width: 1920,
            height: 1080,
            fps,
        };
        let on = |signal, sent| {
            shown(Screen {
                signal,
                sent,
                ..Screen::default()
            })
        };
        assert_eq!(on(active(30), 60), active(60));
        // Not every board knows it.
        assert_eq!(on(active(30), 0), active(30));
        assert_eq!(on(Signal::None, 60), Signal::None);
    }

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
        assert_eq!(load().turned(), 0);
        assert_eq!(load().main(), Main::Face);
        assert!(!load().is_live());
        load().set_live(true).unwrap();
        assert!(load().is_live());
        load().set_live(false).unwrap();
        assert!(!load().is_live());
        for m in Main::COLORS {
            load().set_main(*m).unwrap();
            assert_eq!(load().main(), *m);
        }
        std::fs::write(folder.join(SCREEN_MAIN), "address").unwrap();
        assert_eq!(load().main(), Main::Face);
        for q in 0..4 {
            load().turn(q).unwrap();
            assert_eq!(load().turned(), 90 * u16::from(q));
        }
        for junk in ["45", "360", "-90", "x"] {
            std::fs::write(folder.join(SCREEN_TURN), junk).unwrap();
            assert_eq!(load().turned(), 0, "{junk:?}");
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
