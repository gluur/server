//! What a program with a token does with the computer. To the hub it is a page like any other: only one page has control, and a person can
//! always take it back.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use gluur_core::input::{MOUSE_MAX, ToInput};
use gluur_core::media::Image;
use gluur_core::names;
use gluur_core::power::{Busy, Press, Usb};
use gluur_core::video::{Mode, Quality, Signal, Why};
use tokio::sync::{Semaphore, SemaphorePermit, mpsc, oneshot, watch};
use tokio::time::{sleep, timeout};

use crate::App;
use crate::auth::SignedIn;
use crate::hub::{Desk, PICTURES_WAITING, PageId, Program, ToHub, Who};
use crate::keys::Key;
use crate::live;
use crate::rights::Rights;
use crate::still::{self, Area};
use crate::typing;

/// Who does nothing for so long gives control back.
const IDLE: Duration = Duration::from_secs(120);
/// The first picture can take a while, because the video starts only when somebody watches.
const PICTURE: Duration = Duration::from_secs(8);
/// So much longer while the board looks for the size of the screen.
const SEARCH: Duration = Duration::from_secs(20);
const ANSWER: Duration = Duration::from_secs(2);
/// So many reports are sent at once. In between control can go to somebody else.
const REPORTS: usize = 40;
/// Between the parts of a click: programs overlook a mouse that is too fast.
const MOUSE: Duration = Duration::from_millis(40);

/// What went wrong, in words for the agent.
pub type Problem = String;
/// Width and height.
type Size = (u32, u32);

const TAKEN: &str = "Somebody else controls the computer now, so nothing was sent. Ask the person before you use take_control.";
const ASLEEP: &str = "Keyboard and mouse do not work at the moment. Try again in some seconds.";
const LOST: &str = "Keyboard and mouse stopped working meanwhile, so a part may not have arrived. Take a screenshot before you go on.";
const CAPS: &str = "Caps Lock is on, and the computer does not switch it off, so nothing was typed. Press `capslock` with press_keys and look at the status.";
const CAPS_CAME: &str =
    "Caps Lock went on meanwhile, so the rest was not typed. Take a screenshot before you go on.";
const ENDED: &str =
    "This token no longer works, its user may do less now, or no programs may come in any more.";

pub struct Agents {
    /// The page of each token that has one. Dropping an entry makes the page leave.
    seats: Mutex<HashMap<String, Seat>>,
    /// Only one picture is made at a time: it takes memory and time.
    camera: Semaphore,
    /// The same for everything that needs control.
    turns: Semaphore,
    /// What the programs call themselves, for each token. They say it at the beginning, or each time.
    names: Mutex<HashMap<String, String>>,
    /// When a stranger was in the log last.
    logged: Mutex<Option<Instant>>,
}

struct Seat {
    page: PageId,
    used: watch::Sender<()>,
    /// The hub knows this name.
    name: String,
}

/// A page that leaves the hub in any case.
struct Joined {
    app: Arc<App>,
    page: PageId,
}

impl Drop for Joined {
    fn drop(&mut self) {
        let leave = ToHub::Leave { page: self.page };
        if let Err(mpsc::error::TrySendError::Full(leave)) = self.app.hub.try_send(leave) {
            let hub = self.app.hub.clone();
            tokio::spawn(async move { hub.send(leave).await });
        }
    }
}

/// One request of an agent.
#[derive(Clone)]
pub struct Agent {
    pub app: Arc<App>,
    pub who: SignedIn,
    pub remote: IpAddr,
}

/// A mouse button, as in the USB report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Left = 1,
    Right = 2,
    Middle = 4,
}

/// So many names are kept. That is more than there can be tokens in use, and removed ones must not add up for ever.
const NAMES: usize = 200;
const NAME_MAX: usize = 32;

/// The name to show for a program. It chooses its own, so this proves nothing.
pub fn shown_name(name: &str, title: &str) -> String {
    let id = name.to_ascii_lowercase();
    let is = |start: &str| id == start || id.starts_with(&format!("{start}-"));
    // See notes/mcp.md for where these names come from.
    if is("claude") {
        return "Claude".into();
    }
    if is("codex") {
        return "Codex".into();
    }
    let title = names::clean(title, NAME_MAX);
    if title.is_empty() {
        names::clean(name, NAME_MAX)
    } else {
        title
    }
}

impl Agents {
    fn names(&self) -> MutexGuard<'_, HashMap<String, String>> {
        self.names.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn new() -> Self {
        Agents {
            seats: Mutex::default(),
            camera: Semaphore::new(1),
            turns: Semaphore::new(1),
            names: Mutex::default(),
            logged: Mutex::default(),
        }
    }

    fn seats(&self) -> MutexGuard<'_, HashMap<String, Seat>> {
        self.seats.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Notes that somebody came without a good token, once a minute at most: anybody can do that, and it must not fill the log.
    pub fn refused(&self, from: IpAddr) {
        let mut last = self.logged.lock().unwrap_or_else(PoisonError::into_inner);
        if last.is_none_or(|t| t.elapsed() > Duration::from_secs(60)) {
            *last = Some(Instant::now());
            crate::log(&format!(
                "refused a program without a good token from {from}"
            ));
        }
    }

    /// Whoever wants to do something waits here for the one before.
    pub async fn turn(&self) -> Result<SemaphorePermit<'_>, Problem> {
        self.turns
            .acquire()
            .await
            .map_err(|_| "The server is ending.".into())
    }

    /// All of them give control back.
    pub fn end(&self) {
        self.seats().clear();
    }
}

impl Agent {
    /// What the program says about itself.
    pub fn is_called(&self, name: &str, title: &str) {
        let mut names = self.app.agents.names();
        if names.len() >= NAMES && !names.contains_key(&self.who.id) {
            names.clear();
        }
        names.insert(self.who.id.clone(), shown_name(name, title));
    }

    fn name(&self) -> String {
        let names = self.app.agents.names();
        names.get(&self.who.id).cloned().unwrap_or_default()
    }

    async fn join(
        &self,
        types: bool,
    ) -> Result<
        (
            Joined,
            mpsc::Receiver<crate::hub::Direct>,
            oneshot::Receiver<()>,
        ),
        Problem,
    > {
        let page = live::next_page();
        let (pictures, receiver) = mpsc::channel(PICTURES_WAITING);
        let (accepted, answer) = oneshot::channel();
        let (place, no_place) = oneshot::channel();
        let join = ToHub::Join {
            page,
            session: self.who.id.clone(),
            user: self.who.name.clone(),
            who: Who {
                user: self.who.user.clone(),
                person: self.who.person.clone(),
                program: Some(Program {
                    name: self.name(),
                    token: self.who.token.clone().unwrap_or_default(),
                }),
            },
            types,
            remote: self.remote,
            pictures,
            accepted,
            administrator: self.who.rights.has(Rights::ALL),
            place,
        };
        self.app
            .hub
            .send(join)
            .await
            .map_err(|_| "The server is ending.")?;
        // From here on it leaves again, also when this request is given up.
        let joined = Joined {
            app: self.app.clone(),
            page,
        };
        match answer.await {
            Ok(Some(_)) => Ok((joined, receiver, no_place)),
            _ => Err("Too many people and programs use this device at the moment.".into()),
        }
    }

    /// The page of this token. It stays between the requests, so that keys come from the same one that has control.
    async fn seat(&self) -> Result<PageId, Problem> {
        self.allowed()?;
        let name = self.name();
        let mut renamed = false;
        let there = self.app.agents.seats().get_mut(&self.who.id).and_then(|s| {
            renamed = s.name != name;
            s.name.clone_from(&name);
            s.used.send(()).is_ok().then_some(s.page)
        });
        if let Some(page) = there {
            if renamed {
                self.send(ToHub::Named { page, name }).await?;
            }
            return Ok(page);
        }
        let (joined, _, mut no_place) = self.join(self.who.rights.has(Rights::INPUT)).await?;
        let page = joined.page;
        let (used, mut uses) = watch::channel(());
        let mut alive = self.who.alive.clone();
        tokio::spawn(async move {
            let _joined = joined;
            loop {
                tokio::select! {
                    biased;
                    _ = async { while alive.changed().await.is_ok() {} } => return,
                    _ = &mut no_place => return,
                    r = uses.changed() => if r.is_err() { return },
                    () = sleep(IDLE) => return,
                }
            }
        });
        // Two requests at once: the last one stays, and the page of the other one leaves.
        self.app
            .agents
            .seats()
            .insert(self.who.id.clone(), Seat { page, used, name });
        Ok(page)
    }

    /// Whether it may go on. A request may have waited for others, and in that time a person may have ended all this.
    fn allowed(&self) -> Result<(), Problem> {
        if !self.app.mcp.is_on() || self.who.still().is_err() {
            return Err(ENDED.into());
        }
        Ok(())
    }

    pub fn has_control(&self) -> bool {
        let seat = self.app.agents.seats().get(&self.who.id).map(|s| s.page);
        seat.is_some() && self.app.desk.borrow().controller == seat
    }

    /// Takes control. `from_others`: also when somebody else has it.
    pub async fn control(&self, from_others: bool) -> Result<PageId, Problem> {
        let page = self.seat().await?;
        let now = self.app.desk.borrow().controller;
        if now == Some(page) {
            return Ok(page);
        }
        if now.is_some() && !from_others {
            return Err(TAKEN.into());
        }
        self.send(ToHub::Control { page, again: false }).await?;
        self.wait(|d| d.controller == Some(page))
            .await
            .map_err(|_| "Control did not come. Try again.")?;
        Ok(page)
    }

    pub fn release(&self) {
        self.app.agents.seats().remove(&self.who.id);
    }

    async fn send(&self, m: ToHub) -> Result<(), Problem> {
        self.app
            .hub
            .send(m)
            .await
            .map_err(|_| "The server is ending.".into())
    }

    /// Waits a little until the desk looks like this.
    async fn wait(&self, good: impl FnMut(&Desk) -> bool) -> Result<(), ()> {
        let mut desk = self.app.desk.clone();
        let result = timeout(ANSWER, desk.wait_for(good)).await;
        matches!(result, Ok(Ok(_))).then_some(()).ok_or(())
    }

    /// Waits a little for an input role, and says that what comes now is meant for it. When that one is replaced in the middle of
    /// something, the rest of it does not count, and [`Self::still`] says so.
    async fn listens(&self, page: PageId) -> Result<(), ()> {
        self.wait(|d| d.ready).await?;
        let role = self.app.desk.borrow().role;
        self.send(ToHub::Heard { page, role })
            .await
            .map_err(|_| ())?;
        self.wait(|d| d.works() && d.role == role).await
    }

    /// Whether this page still controls the computer.
    fn still(&self, page: PageId) -> Result<(), Problem> {
        self.allowed()?;
        let desk = self.app.desk.borrow();
        if desk.controller != Some(page) {
            return Err(TAKEN.into());
        }
        // Then keys can get lost, and the agent must not think that they arrived.
        desk.works().then_some(()).ok_or_else(|| LOST.into())
    }

    /// Control, and a computer that listens.
    async fn hands(&self) -> Result<PageId, Problem> {
        let page = self.control(false).await?;
        self.listens(page).await.map_err(|()| ASLEEP)?;
        match self.app.desk.borrow().usb {
            None => Err("Keyboard and mouse for the computer are not set up on this device.".into()),
            Some(Usb::Unplugged) => {
                Err("The computer does not see the keyboard and mouse. It is off, or the USB cable is not connected.".into())
            }
            Some(Usb::Asleep | Usb::Ready | Usb::Quiet) => Ok(page),
        }
    }

    async fn events(
        &self,
        page: PageId,
        events: impl IntoIterator<Item = ToInput>,
    ) -> Result<(), Problem> {
        for event in events {
            self.send(ToHub::Input { page, event }).await?;
        }
        Ok(())
    }

    /// Presses the keys one after the other, and holds each for this long.
    pub async fn press(&self, keys: &[Key], hold: Duration) -> Result<(), Problem> {
        let page = self.hands().await?;
        let still = || self.still(page);
        typing::press(&self.app.hub, page, keys, hold, REPORTS / 2, still, |_| {}).await
    }

    /// Types a text, with Caps Lock off. `false`: this computer does not say whether it is on.
    pub async fn text(&self, keys: &[Key]) -> Result<bool, Problem> {
        let page = self.hands().await?;
        let off = typing::caps_off(&self.app, page).await;
        self.still(page)?;
        let _off = off.ok_or(CAPS)?;
        let caps = || self.app.desk.borrow().caps();
        let known = caps().is_some();
        let still = || -> Result<(), Problem> {
            self.still(page)?;
            if caps() == Some(true) {
                return Err(CAPS_CAME.into());
            }
            Ok(())
        };
        let (hub, zero) = (&self.app.hub, Duration::ZERO);
        typing::press(hub, page, keys, zero, REPORTS / 2, still, |_| {}).await?;
        Ok(known)
    }

    fn mouse(at: (u16, u16), buttons: u8, wheel: i8) -> ToInput {
        ToInput::Mouse {
            buttons,
            x: at.0,
            y: at.1,
            wheel,
        }
    }

    /// The size of the screen and of its picture.
    pub fn sizes(&self) -> Result<[Size; 2], Problem> {
        match self.app.screen.borrow().signal {
            Signal::Active { width, height, .. } if width > 0 && height > 0 => {
                let size = (width.into(), height.into());
                Ok([size, still::shown(size.0, size.1)])
            }
            Signal::None => {
                Err("There is no picture: the computer is off, sleeps or is not connected.".into())
            }
            Signal::Unusable(mode) => Err(unusable(mode)),
            _ => Err("The size of the screen is not known yet. Take a screenshot first.".into()),
        }
    }

    /// From a pixel in a picture of the whole screen to a place for the mouse.
    fn place(&self, x: u32, y: u32) -> Result<(u16, u16), Problem> {
        let [_, (width, height)] = self.sizes()?;
        if x >= width || y >= height {
            return Err(format!(
                "{x}, {y} is outside of the screen, which is {width} x {height} in a screenshot."
            ));
        }
        let scale = |v: u32, size: u32| ((2 * v + 1) * u32::from(MOUSE_MAX) / (2 * size)) as u16;
        Ok((scale(x, width), scale(y, height)))
    }

    /// `count` 0 only moves. `keys` are held meanwhile.
    pub async fn click(
        &self,
        x: u32,
        y: u32,
        button: Button,
        count: u8,
        keys: u8,
    ) -> Result<(), Problem> {
        let at = self.place(x, y)?;
        let page = self.hands().await?;
        let down = ToInput::Keyboard {
            modifiers: keys,
            keys: [0; 6],
        };
        self.events(page, (keys != 0).then_some(down)).await?;
        self.events(page, [Self::mouse(at, 0, 0)]).await?;
        for _ in 0..count {
            sleep(MOUSE).await;
            self.events(page, [Self::mouse(at, button as u8, 0)])
                .await?;
            sleep(MOUSE).await;
            self.events(page, [Self::mouse(at, 0, 0)]).await?;
        }
        sleep(MOUSE).await;
        self.events(page, (keys != 0).then_some(Key::UP)).await?;
        self.still(page)
    }

    pub async fn drag(
        &self,
        from: (u32, u32),
        to: (u32, u32),
        button: Button,
    ) -> Result<(), Problem> {
        const STEPS: i32 = 12;
        let (from, to) = (self.place(from.0, from.1)?, self.place(to.0, to.1)?);
        let page = self.hands().await?;
        self.events(page, [Self::mouse(from, 0, 0)]).await?;
        for i in 0..=STEPS {
            sleep(MOUSE).await;
            let between =
                |a: u16, b: u16| (i32::from(a) + (i32::from(b) - i32::from(a)) * i / STEPS) as u16;
            let at = (between(from.0, to.0), between(from.1, to.1));
            self.events(page, [Self::mouse(at, button as u8, 0)])
                .await?;
        }
        sleep(MOUSE).await;
        self.events(page, [Self::mouse(to, 0, 0)]).await?;
        self.still(page)
    }

    pub async fn scroll(&self, x: u32, y: u32, up: bool, steps: u8) -> Result<(), Problem> {
        let at = self.place(x, y)?;
        let page = self.hands().await?;
        self.events(page, [Self::mouse(at, 0, 0)]).await?;
        for _ in 0..steps {
            sleep(MOUSE / 2).await;
            self.events(page, [Self::mouse(at, 0, if up { 1 } else { -1 })])
                .await?;
        }
        self.still(page)
    }

    pub async fn power(&self, press: Press) -> Result<(), Problem> {
        let page = self.control(false).await?;
        self.listens(page).await.map_err(
            |()| "The power buttons do not work at the moment. Try again in some seconds.",
        )?;
        match self.app.desk.borrow().power {
            None => return Err("This device has no power buttons.".into()),
            Some(p) if !p.has(press) => {
                return Err("This button of the computer is not connected to the device.".into());
            }
            Some(p) if p.busy != Busy::No => {
                return Err("The last press is not over yet. Try again in some seconds.".into());
            }
            Some(_) => {}
        }
        self.send(ToHub::Press { page, press }).await?;
        self.wait(|d| d.power.is_some_and(|p| p.busy != Busy::No))
            .await
            .map_err(|()| "The button was not pressed.")?;
        Ok(())
    }

    fn has_drive(&self) -> Result<(), Problem> {
        let drive = self.app.desk.borrow().drive.is_some();
        drive
            .then_some(())
            .ok_or_else(|| "There is no virtual drive at the moment.".into())
    }

    /// `None` if that image is in the drive now, and otherwise what the drive says.
    pub async fn insert(&self, name: &str, cd: bool) -> Result<(), Problem> {
        let image = Image::new(name).ok_or("There is no image with this name. See list_images.")?;
        let file = self
            .app
            .images
            .open(name)
            .await
            .map_err(|_| "There is no image with this name. See list_images.")?;
        let page = self.control(false).await?;
        self.has_drive()?;
        let wanted = Some((image.clone(), cd));
        self.send(ToHub::Insert {
            page,
            image,
            cd,
            file: Some(file),
        })
        .await?;
        self.wait(|d| {
            d.drive
                .as_ref()
                .is_some_and(|d| d.inserted == wanted && d.problem.is_none())
        })
        .await
        .map_err(|()| self.drive_problem())
    }

    pub async fn eject(&self, force: bool) -> Result<(), Problem> {
        let page = self.control(false).await?;
        self.has_drive()?;
        self.send(ToHub::Eject { page, force }).await?;
        self.wait(|d| d.drive.as_ref().is_some_and(|d| d.inserted.is_none()))
            .await
            .map_err(|()| self.drive_problem())
    }

    fn drive_problem(&self) -> Problem {
        use gluur_core::media::Problem as P;
        let problem = self
            .app
            .desk
            .borrow()
            .drive
            .as_ref()
            .and_then(|d| d.problem);
        match problem {
            Some(P::Locked) => "The computer has locked the drive. Eject the disk in its system first. With force it comes out anyway, and data can be lost.",
            Some(P::CdSize) => "An image of this size cannot be a CD. Insert it as a USB disk.",
            Some(P::Image) => "This image cannot be used.",
            None => "The drive did not answer in time. Look at the status.",
        }
        .into()
    }

    pub async fn quality(&self, quality: Quality) -> Result<(), Problem> {
        let page = self.control(false).await?;
        if self.app.desk.borrow().quality.is_none() {
            return Err("The quality of the video cannot be chosen on this device.".into());
        }
        self.send(ToHub::Quality { page, quality }).await?;
        self.wait(|d| d.quality == Some(quality))
            .await
            .map_err(|()| TAKEN.into())
    }

    /// A JPEG of the screen, or of a part of it that is given in pixels of a picture of the whole screen. Also the size of the JPEG.
    pub async fn screenshot(&self, part: Option<Area>) -> Result<(Vec<u8>, (u32, u32)), Problem> {
        let _turn = self
            .app
            .agents
            .camera
            .acquire()
            .await
            .map_err(|_| "The server is ending.")?;
        self.allowed()?;
        let video = self.picture().await?;
        self.allowed()?;
        let [screen, whole] = self.sizes()?;
        let area = match part {
            None => Area {
                x: 0,
                y: 0,
                width: screen.0,
                height: screen.1,
            },
            Some(a) => enlarged(a, whole, screen).ok_or_else(|| {
                format!(
                    "This part is not inside of the screen, which is {} x {} in a screenshot.",
                    whole.0, whole.1
                )
            })?,
        };
        let (done, made) = oneshot::channel();
        let work = move || {
            // The video for the people is more important. If this does not work, the picture is made anyway.
            let _ = rustix::process::setpriority_process(None, 10);
            let _ = done.send(still::jpeg(&video, Some(area)));
        };
        let thread = std::thread::Builder::new().name("still".into());
        thread
            .spawn(work)
            .map_err(|_| "The device is too busy. Try again.")?;
        let jpeg = made
            .await
            .ok()
            .flatten()
            .ok_or("The picture cannot be read. Try again.")?;
        Ok((jpeg, still::shown(area.width, area.height)))
    }

    /// The next complete picture of the video.
    async fn picture(&self) -> Result<Vec<u8>, Problem> {
        let (joined, mut pictures, _no_place) = self.join(false).await?;
        self.send(ToHub::Direct {
            page: joined.page,
            why: None,
        })
        .await?;
        let complete = async {
            loop {
                match pictures.recv().await {
                    // After one byte and the time.
                    Some(p) if p.complete => return p.message.get(9..).map(<[u8]>::to_vec),
                    Some(_) => {}
                    None => return None,
                }
            }
        };
        tokio::pin!(complete);
        let mut video = timeout(PICTURE, &mut complete).await;
        if video.is_err() && self.app.screen.borrow().signal == Signal::Unknown {
            video = timeout(SEARCH, complete).await;
        }
        if let Ok(Some(video)) = video {
            return Ok(video);
        }
        let screen = *self.app.screen.borrow();
        if let (Signal::Unusable(mode), false) = (screen.signal, screen.stuck) {
            return Err(unusable(mode));
        }
        Err(if screen.stuck {
            "The video hardware of the device does not answer. The device must be restarted. Keyboard and mouse still work."
        } else if screen.signal == Signal::None {
            "There is no picture: the computer is off, sleeps or is not connected. A key press may wake it."
        } else {
            "No picture came. Try again in some seconds."
        }
        .into())
    }
}

/// Why there is no picture, and what helps.
pub fn unusable(m: Mode) -> String {
    let size = m.size.map_or(String::new(), |s| s.to_string());
    let fps = if m.fps == 0 {
        String::new()
    } else {
        format!(" with {} pictures per second", m.fps)
    };
    let what = match (m.why, m.size) {
        (_, None) => "a screen size or picture rate".into(),
        (Why::Size, _) => format!("the screen size {size}{fps}"),
        (Why::Rate, _) => format!("a picture rate{fps} at {size}"),
        (Why::Signal, _) => format!("a kind of signal at {size}{fps}"),
    };
    format!(
        "There is no picture: the computer uses {what} that this device cannot show. Set the computer to 1920x1080 with 60 pictures per second. Keyboard and mouse still work."
    )
}

/// From pixels in a picture of the whole screen to pixels of the screen. `None` if it is not inside.
fn enlarged(a: Area, whole: (u32, u32), screen: (u32, u32)) -> Option<Area> {
    let (right, bottom) = (a.x.checked_add(a.width)?, a.y.checked_add(a.height)?);
    if a.width == 0 || a.height == 0 || right > whole.0 || bottom > whole.1 {
        return None;
    }
    let (across, down) = (
        |v: u32| v * screen.0 / whole.0,
        |v: u32| v * screen.1 / whole.1,
    );
    let (x, y) = (across(a.x), down(a.y));
    Some(Area {
        x,
        y,
        width: across(right) - x,
        height: down(bottom) - y,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_part_of_the_picture_is_the_same_part_of_the_screen() {
        let a = |x, y, width, height| Area {
            x,
            y,
            width,
            height,
        };
        let e = |a| enlarged(a, (1280, 720), (1920, 1080));
        assert_eq!(e(a(0, 0, 1280, 720)), Some(a(0, 0, 1920, 1080)));
        assert_eq!(e(a(100, 200, 300, 100)), Some(a(150, 300, 450, 150)));
        assert_eq!(e(a(1279, 719, 1, 1)), Some(a(1918, 1078, 2, 2)));
        for bad in [
            a(0, 0, 0, 1),
            a(1, 0, 1280, 1),
            a(0, 700, 1, 21),
            a(u32::MAX, 0, 2, 2),
        ] {
            assert_eq!(e(bad), None);
        }
    }
}
