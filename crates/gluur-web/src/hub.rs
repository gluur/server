//! Connects the open pages with the video and input roles, and sends the video over WebRTC.

use std::collections::HashMap;
use std::fs::File;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::os::fd::AsFd;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use gluur_core::board::{OpenPacketCrypto, PACKETS};
use gluur_core::input::{Held, ToInput};
use gluur_core::link::{Inbox, Message, encode};
use gluur_core::media::{self, DriveState, Image, Problem, ToDrive};
use gluur_core::power::{
    Computer, FromInput, Locks, PowerState, Press, SupplyAsk, SupplyState, Usb,
};
use gluur_core::video::{FromVideo, Picture, Quality, Signal, Small, ToVideo};
use gluur_rtc::Viewer;
use tokio::io::{AsyncReadExt, AsyncWriteExt, Interest};
use tokio::net::UdpSocket;
use tokio::net::UnixStream;
use tokio::net::unix::OwnedReadHalf;
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant as TokioInstant;

use crate::send;
use crate::wiggle;

/// Pages that can be open at the same time.
pub const PAGES_MAX: usize = 8;
/// Of these for one user who is no administrator, with the programs of that user.
const PAGES_USER: usize = 4;
/// Pictures that may wait for a page without WebRTC: about a second, or half of that. See also `live::LATE`.
pub const PICTURES_WAITING: usize = 30;
/// A page repeats held keys every second. When that stops, for example because its network is gone, let go of them:
/// otherwise the attached computer would see a key that is held forever.
const HOLD: Duration = Duration::from_secs(3);
/// Do not ask the video role for complete pictures more often than this.
const REQUEST: Duration = Duration::from_millis(250);
/// All viewers get a complete picture when one asks for it, and it is large. So one that asks again and again, because its network is
/// slow, has to wait until the last one is this old. Who watches alone holds up nobody and does not wait.
const AGAIN: Duration = Duration::from_secs(2);
/// A page that did not ask for so long has a good reason and does not wait.
const FORGET: Duration = Duration::from_secs(10);
/// Somebody watches and there is a signal, but no picture for so long: tell the pages.
const MISSING: Duration = Duration::from_secs(3);
/// While somebody watches the hub wakes up at least every `TICK`. When nothing happened for `PAUSE`, other work held it up.
const PAUSE: Duration = Duration::from_millis(50);
const TICK: Duration = Duration::from_millis(40);
/// Each other quality needs a new encoder, so not more often than this. The last choice wins.
const CHOICE: Duration = Duration::from_secs(1);
/// Who takes control again within this time was not really gone.
const SAME: Duration = Duration::from_secs(60);
/// How soon to try again to let go of all keys, when the input role had no room for that.
const RELEASE: Duration = Duration::from_millis(50);
/// After such a pause at the keys it is no longer the text of which something was lost.
const QUIET: Duration = Duration::from_millis(500);

pub type PageId = u64;

/// The number of this key, HID Usage Tables, 10.
const CAPS_LOCK: u8 = 0x39;
/// So long it can take until the computer says that Caps Lock changed.
pub const CAPS: Duration = Duration::from_secs(1);

/// What the pages show about the screen.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Screen {
    pub signal: Signal,
    /// How many pictures per second the computer sends, or 0. The signal says how many of them we show.
    pub sent: u16,
    /// There is a signal, but no picture comes.
    pub missing: bool,
    /// The video hardware does not answer; only a restart of the device helps.
    pub stuck: bool,
}

/// What the pages show about keyboard, mouse, power and the drive.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Desk {
    /// The only page whose keys, mouse and power presses count.
    pub controller: Option<PageId>,
    /// The same, for people.
    pub who: Option<Who>,
    /// The input role is there and has let go of everything: it says so with its first message. Not while it is so slow that input
    /// gets lost.
    pub ready: bool,
    /// Counts the input roles. After a new one the page with control says that it knows, see [`ToHub::Heard`].
    pub role: u32,
    /// It has said so for this role.
    pub heard: bool,
    /// `None`: there are no power buttons.
    pub power: Option<PowerState>,
    /// What the power light says. `power` has what we believe.
    pub light: Option<Computer>,
    /// `None`: no board is in the supply of the computer.
    pub supply: Option<SupplyState>,
    /// `None`: the computer sees no keyboard and mouse.
    pub usb: Option<Usb>,
    /// `None`: the computer has not said it.
    pub locks: Option<Locks>,
    /// We pressed Caps Lock, and it is not like this yet.
    pub caps_to: Option<bool>,
    /// `None`: there is no virtual drive.
    pub drive: Option<DriveState>,
    /// `None`: nobody can choose it.
    pub quality: Option<Quality>,
}

impl Desk {
    /// What the page with control sends now reaches the computer.
    pub fn works(&self) -> bool {
        self.ready && self.heard
    }

    pub fn caps(&self) -> Option<bool> {
        self.locks.map(|l| l.caps)
    }
}

/// Who is behind a page, to show it to others. No right depends on any of this.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Who {
    /// The number of the user.
    pub user: String,
    /// The name of the user.
    pub person: String,
    /// `None`: a person with a browser.
    pub program: Option<Program>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    /// What it calls itself, which can be anything. Already cleaned, and empty when it says nothing.
    pub name: String,
    /// The name that a person gave its token.
    pub token: String,
}

/// Who uses the device, for its tiny screen. No names.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Used {
    /// Pages that watch, also the one with control.
    pub viewers: u8,
    /// Somebody controls the computer, since then.
    pub control: Option<Instant>,
    /// Another number each time that somebody takes control, but not when the same user comes back soon.
    pub taken: u32,
}

/// Counts the pictures of the video and their bytes, as they come from the encoder.
#[derive(Debug, Default)]
pub struct Made(Mutex<(u64, u64)>);

impl Made {
    pub fn get(&self) -> (u64, u64) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn add(&self, bytes: usize) {
        let mut n = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        *n = (n.0 + 1, n.1 + bytes as u64);
    }
}

/// Why a page does not use WebRTC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NoRtc {
    /// The browser does not have it, or it is switched off.
    None,
    /// We refused its offer.
    Refused,
    /// It did not take our answer.
    Answer,
    /// No connection came.
    Udp,
    /// The connection is there, and no picture appeared.
    Picture,
}

/// A picture for a page without WebRTC.
pub struct Direct {
    pub complete: bool,
    pub made: Instant,
    /// As the page gets it.
    pub message: Bytes,
}

pub enum ToHub {
    Join {
        page: PageId,
        /// The login of this page.
        session: String,
        /// The name of the user, for the log.
        user: String,
        who: Who,
        /// The user may use keyboard and mouse, so the page gets control if nobody has it.
        types: bool,
        remote: IpAddr,
        pictures: mpsc::Sender<Direct>,
        /// `None`: there are too many. Otherwise the number of the input role that is there now.
        accepted: oneshot::Sender<Option<u32>>,
        /// Has every permission. Another page goes for this one if it has to.
        administrator: bool,
        /// It is dropped when the page loses its place.
        place: oneshot::Sender<()>,
    },
    Leave {
        page: PageId,
    },
    /// Start WebRTC. The answer is SDP. `reached` is the address at which the browser reached us.
    Offer {
        page: PageId,
        sdp: String,
        reached: IpAddr,
        answer: oneshot::Sender<Option<String>>,
    },
    /// Send pictures over the page's own connection instead of WebRTC. Without a reason it only needs a complete picture.
    Direct {
        page: PageId,
        why: Option<NoRtc>,
    },
    /// The same while WebRTC still connects, so that nobody waits for a picture.
    Meanwhile {
        page: PageId,
    },
    /// The picture comes over WebRTC now.
    Webrtc {
        page: PageId,
    },
    /// The page's own connection is too slow. It skips pictures until a complete one.
    Late {
        page: PageId,
    },
    /// A program calls itself something else now.
    Named {
        page: PageId,
        name: String,
    },
    /// The page wants to control the computer.
    Control {
        page: PageId,
        /// It had control before its connection was lost, and must not take it from somebody else.
        again: bool,
    },
    /// The page knows of this input role. Everything that it sent before this was meant for the one before, and may have waited long in the
    /// connection. It must not reach the new one: that would be the end of a text whose middle is lost, or a mouse button.
    Heard {
        page: PageId,
        role: u32,
    },
    /// Caps Lock goes off for a text, if it is on. The answer says that this was looked at; then see [`Desk::caps_to`].
    CapsOff {
        page: PageId,
        seen: oneshot::Sender<()>,
    },
    /// The text ended: Caps Lock is as it was before. When the page goes or loses control, that comes by itself.
    CapsBack {
        page: PageId,
    },
    /// Keys or mouse. They count only from the page that has control.
    Input {
        page: PageId,
        event: ToInput,
    },
    /// The screen on the device shows small pictures in this room.
    Small(Option<(u16, u16)>),
    /// Somebody at the touch screen of the device wants this, and may. Nobody needs control for it.
    PressHere(Press),
    /// The same for the power buttons.
    Press {
        page: PageId,
        press: Press,
    },
    /// The same for the supply of the computer.
    Supply {
        page: PageId,
        ask: SupplyAsk,
    },
    /// The same for the virtual drive. Without a file the image could not be opened.
    Insert {
        page: PageId,
        image: Image,
        cd: bool,
        file: Option<File>,
    },
    Eject {
        page: PageId,
        force: bool,
    },
    /// The same for the quality of the video, for everybody who watches.
    Quality {
        page: PageId,
        quality: Quality,
    },
    VideoRole(UnixStream),
    VideoStuck(bool),
    InputRole(UnixStream),
    DriveRole(UnixStream),
}

struct Page {
    session: String,
    administrator: bool,
    /// Dropping it tells the page that it has no place any more.
    _place: oneshot::Sender<()>,
    user: String,
    who: Who,
    remote: IpAddr,
    pictures: mpsc::Sender<Direct>,
    viewer: Option<Viewer>,
    /// The address that the browser got for WebRTC.
    offered: Option<SocketAddr>,
    direct: bool,
    /// The last input role that it knows of.
    heard: u32,
    /// The direct connection lost a picture and waits for a complete one.
    need_complete: bool,
    /// When it last asked for a complete picture and did not have to wait.
    asked: Option<Instant>,
}

impl Page {
    /// Writes down who did something.
    fn log(&self, what: &str) {
        crate::log(&format!("{:?} at {} {what}", self.user, self.remote));
    }

    fn watches(&self) -> bool {
        self.direct || self.viewer.as_ref().is_some_and(Viewer::is_connected)
    }

    fn start_direct(&mut self, wanted: &mut Wanted, now: Instant) {
        self.direct = true;
        self.need_complete = true;
        self.ask(wanted, false, now);
    }

    /// It needs a complete picture. `alone`: nobody else watches.
    fn ask(&mut self, wanted: &mut Wanted, alone: bool, now: Instant) {
        if alone || self.asked.is_none_or(|t| now >= t + FORGET) {
            self.asked = Some(now);
            *wanted = Wanted::Soon;
        } else if *wanted == Wanted::No {
            *wanted = Wanted::Later;
        }
    }
}

/// A complete picture.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Wanted {
    No,
    Later,
    Soon,
}

/// Room for a pasted text of some thousand letters, which comes all at once.
const TEXT: usize = 16 * 1024;

/// Sends messages to a role from a task of its own, so that a slow role does not hold up the hub.
struct RoleSender<M>(mpsc::Sender<M>);

impl<M: Message + Send + Sync + 'static> RoleSender<M> {
    /// `room` is for messages that wait.
    fn new(mut to: impl tokio::io::AsyncWrite + Unpin + Send + 'static, room: usize) -> Self {
        let (tx, mut rx) = mpsc::channel::<M>(room);
        tokio::spawn(async move {
            let mut out = Vec::new();
            while let Some(m) = rx.recv().await {
                out.clear();
                encode(&m, &mut out);
                if to.write_all(&out).await.is_err() {
                    break;
                }
            }
        });
        RoleSender(tx)
    }

    /// An error means that the role is gone, or that it reads too slowly.
    fn send(&self, m: M) -> Result<(), TrySendError<M>> {
        self.0.try_send(m)
    }

    /// Less than half of the room is used.
    fn has_room(&self) -> bool {
        self.0.capacity() > self.0.max_capacity() / 2
    }
}

struct VideoRole {
    from: OwnedReadHalf,
    inbox: Inbox<FromVideo>,
    to: RoleSender<ToVideo>,
    started: bool,
    /// It makes small pictures for this room.
    room: Option<(u16, u16)>,
    /// It knows this choice, since then.
    quality: Option<(Quality, Instant)>,
}

impl VideoRole {
    /// When it can be told about this choice. `None`: it knows it.
    fn next_choice(&self, wanted: Option<Quality>, now: Instant) -> Option<Instant> {
        let wanted = wanted?;
        match self.quality {
            None => Some(now),
            Some((q, since)) => (q != wanted).then(|| since + CHOICE),
        }
    }
}

struct InputRole {
    from: OwnedReadHalf,
    inbox: Inbox<FromInput>,
    to: RoleSender<ToInput>,
    /// It had no room for something, maybe for the end of a key press. So all keys must be released before anything else.
    owes_release: bool,
    /// It has said that it is there.
    answers: bool,
    /// Something was lost, and until it works again no key counts: with a hole in it, a text could mean anything. The time of the
    /// last key that was lost.
    behind: Option<Instant>,
}

impl InputRole {
    /// Whether this must not reach the computer.
    fn refuses(&mut self, m: &ToInput, now: Instant) -> bool {
        let Some(last) = &mut self.behind else {
            return false;
        };
        match m {
            ToInput::Keyboard { .. } | ToInput::Typed { .. } => *last = now,
            // Nobody wants a press that comes some time later.
            ToInput::Press(_) | ToInput::Supply(_) => {}
            // They say where the mouse is, so nothing is wrong when some are missing.
            ToInput::Mouse { .. } | ToInput::Move { .. } | ToInput::Release | ToInput::Silent => {
                return false;
            }
        }
        true
    }

    fn catches_up(&mut self, now: Instant) {
        let quiet = self.behind.is_some_and(|t| now >= t + QUIET);
        if quiet && !self.owes_release && self.to.has_room() {
            self.behind = None;
        }
    }

    fn is_ready(&self) -> bool {
        self.answers && self.behind.is_none()
    }
}

pub struct Hub {
    commands: mpsc::Receiver<ToHub>,
    udp: UdpSocket,
    /// The socket takes IPv6 addresses, also for IPv4.
    v6: bool,
    port: u16,
    screen: watch::Sender<Screen>,
    desk: watch::Sender<Desk>,
    used: watch::Sender<Used>,
    /// Who had control last: the user, since when, and until when.
    last_control: Option<(String, Instant, Instant)>,
    /// A program took control from the person at this page, who gets it back afterwards.
    lent: Option<PageId>,
    pages: HashMap<PageId, Page>,
    video: Option<VideoRole>,
    input: Option<InputRole>,
    /// It keeps the borders between messages, unlike a real stream.
    drive: Option<UnixStream>,
    /// What the page with control holds down.
    held: Held,
    wiggle: wiggle::Clock,
    /// We switched Caps Lock off for a text, and must switch it on again.
    owes_caps: bool,
    /// When we last pressed it.
    pressed_caps: Option<Instant>,
    /// The socket is full; wait until it takes packets again.
    blocked: bool,
    wanted: Wanted,
    last_request: Option<Instant>,
    last_complete: Option<Instant>,
    /// When the last picture came, or when the video role was asked to begin.
    last_picture: Instant,
    crypto: Option<OpenPacketCrypto>,
    /// Packets for one call at most.
    group: usize,
    /// Pages that watch.
    watching: usize,
    pub made: Arc<Made>,
    room: Option<(u16, u16)>,
    /// The newest one.
    pub small: watch::Sender<Option<Arc<Small>>>,
}

enum Happened {
    Command(Option<ToHub>),
    Packets,
    CanSend,
    Video(io::Result<usize>),
    Input(io::Result<usize>),
    Drive,
    Time,
}

impl Hub {
    pub fn new(
        commands: mpsc::Receiver<ToHub>,
        udp: UdpSocket,
        screen: watch::Sender<Screen>,
        desk: watch::Sender<Desk>,
        used: watch::Sender<Used>,
        (crypto, groups): (Option<OpenPacketCrypto>, bool),
        wiggle: wiggle::Clock,
    ) -> io::Result<Self> {
        let local = udp.local_addr()?;
        Ok(Hub {
            commands,
            v6: local.is_ipv6(),
            port: local.port(),
            udp,
            screen,
            desk,
            used,
            last_control: None,
            lent: None,
            pages: HashMap::new(),
            video: None,
            input: None,
            drive: None,
            wiggle,
            owes_caps: false,
            pressed_caps: None,
            held: Held::default(),
            blocked: false,
            wanted: Wanted::No,
            last_request: None,
            last_complete: None,
            last_picture: Instant::now(),
            crypto,
            group: if groups { PACKETS } else { 1 },
            watching: 0,
            made: Arc::default(),
            room: None,
            small: watch::channel(None).0,
        })
    }

    pub async fn run(mut self) {
        let mut last = Instant::now();
        loop {
            let happened = self.wait().await;
            let now = Instant::now();
            if now > last + PAUSE {
                for v in self.pages.values_mut().filter_map(|p| p.viewer.as_mut()) {
                    v.paused(last, now);
                }
            }
            last = now;
            match happened {
                Happened::Command(Some(c)) => self.command(c, now),
                Happened::Command(None) => return,
                Happened::Packets => self.receive(now),
                Happened::CanSend => self.blocked = false,
                Happened::Video(r) => self.video_data(r, now),
                Happened::Input(r) => self.input_data(r),
                Happened::Drive => self.drive_data(),
                Happened::Time => {}
            }
            self.after(now);
        }
    }

    async fn wait(&mut self) -> Happened {
        let next = TokioInstant::from_std(self.next_time());
        let video = async {
            match &mut self.video {
                Some(v) => {
                    let buf = v.inbox.space();
                    buf.reserve(64 * 1024);
                    v.from.read_buf(buf).await
                }
                None => std::future::pending().await,
            }
        };
        let input = async {
            match &mut self.input {
                Some(i) => {
                    let buf = i.inbox.space();
                    buf.reserve(1024);
                    i.from.read_buf(buf).await
                }
                None => std::future::pending().await,
            }
        };
        let drive = async {
            match &self.drive {
                // An error shows again when it is read.
                Some(d) => drop(d.readable().await),
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            // Commands first: they are small and include the keyboard.
            biased;
            c = self.commands.recv() => Happened::Command(c),
            _ = self.udp.readable() => Happened::Packets,
            _ = self.udp.writable(), if self.blocked => Happened::CanSend,
            r = input => Happened::Input(r),
            () = drive => Happened::Drive,
            r = video => Happened::Video(r),
            () = tokio::time::sleep_until(next) => Happened::Time,
        }
    }

    fn next_time(&self) -> Instant {
        let mut next = Instant::now() + Duration::from_secs(5);
        for p in self.pages.values() {
            if let Some(v) = &p.viewer {
                next = next.min(v.next_wake());
            }
        }
        if let Some(t) = self.held.since() {
            next = next.min(t + HOLD);
        }
        next = next.min(self.wiggle.next().unwrap_or(next));
        if self.input.as_ref().is_some_and(|i| i.behind.is_some()) {
            next = next.min(Instant::now() + RELEASE);
        }
        if self.wanted != Wanted::No {
            next = next.min(self.next_request().unwrap_or(next));
        }
        if let Some(v) = &self.video {
            let now = Instant::now();
            if v.started {
                next = next.min(now + TICK);
                // Only with a signal a picture can be missing, see `control_video`. Otherwise this time would stay in the past.
                let screen = *self.screen.borrow();
                if matches!(screen.signal, Signal::Active { .. }) && !screen.missing {
                    next = next.min(self.last_picture + MISSING);
                }
            }
            let quality = self.desk.borrow().quality;
            next = next.min(v.next_choice(quality, now).unwrap_or(next));
        }
        next
    }

    /// When the video role may be asked for the complete picture that is wanted. `None`: at once.
    fn next_request(&self) -> Option<Instant> {
        let soon = self.last_request.map(|t| t + REQUEST);
        match self.wanted {
            Wanted::Later => soon.max(self.last_complete.map(|t| t + AGAIN)),
            _ => soon,
        }
    }

    fn command(&mut self, c: ToHub, now: Instant) {
        match c {
            ToHub::Join {
                page,
                session,
                user,
                types,
                remote,
                pictures,
                accepted,
                who,
                administrator,
                place,
            } => {
                let ok = self.has_room(&who, administrator);
                if ok {
                    let p = Page {
                        session,
                        administrator,
                        _place: place,
                        user,
                        who,
                        remote,
                        pictures,
                        viewer: None,
                        offered: None,
                        direct: false,
                        // Whatever it sends is newer than this role.
                        heard: self.desk.borrow().role,
                        need_complete: true,
                        asked: None,
                    };
                    self.pages.insert(page, p);
                }
                let role = self.desk.borrow().role;
                let _ = accepted.send(ok.then_some(role));
                if ok && types && self.controller().is_none() {
                    self.give_control(Some(page));
                }
            }
            ToHub::Leave { page } => self.leave(page),
            ToHub::Offer {
                page,
                sdp,
                reached,
                answer,
            } => {
                let result = self.pages.get_mut(&page).and_then(|p| {
                    let local = SocketAddr::new(reached, self.port);
                    let made = Viewer::new(&sdp, local, self.crypto, now);
                    let made = made.map_err(|e| {
                        // Perhaps it has words of the browser in it.
                        let e: String = e.to_string().chars().take(200).collect();
                        p.log(&format!(
                            "made an offer for WebRTC that does not work: {e:?}"
                        ));
                    });
                    let (viewer, sdp) = made.ok()?;
                    (p.viewer, p.offered) = (Some(viewer), Some(local));
                    p.direct = false;
                    Some(sdp)
                });
                let _ = answer.send(result);
            }
            ToHub::Direct { page, why } => {
                if let Some(p) = self.pages.get_mut(&page) {
                    let viewer = p.viewer.take();
                    if let Some(why) = why {
                        p.log(&format!(
                            "gets the picture without WebRTC: {}",
                            reason(why, viewer.as_ref(), p.offered)
                        ));
                    }
                    // What has begun while WebRTC was tried goes on.
                    if why.is_none() || !p.direct {
                        p.start_direct(&mut self.wanted, now);
                    }
                }
            }
            ToHub::Meanwhile { page } => {
                if let Some(p) = self.pages.get_mut(&page) {
                    p.start_direct(&mut self.wanted, now);
                }
            }
            ToHub::Webrtc { page } => {
                if let Some(p) = self.pages.get_mut(&page)
                    && p.viewer.as_ref().is_some_and(Viewer::is_connected)
                {
                    p.direct = false;
                }
            }
            ToHub::Late { page } => {
                if let Some(p) = self.pages.get_mut(&page) {
                    p.need_complete = true;
                    p.ask(&mut self.wanted, self.watching <= 1, now);
                }
            }
            ToHub::Named { page, name } => {
                if let Some(p) = self
                    .pages
                    .get_mut(&page)
                    .and_then(|p| p.who.program.as_mut())
                {
                    p.name = name;
                    self.show_who();
                }
            }
            ToHub::Control { page, again } => {
                let Some(me) = self.pages.get(&page) else {
                    return;
                };
                let old = self.controller();
                let mine = |p: PageId| self.pages.get(&p).is_some_and(|p| p.session == me.session);
                if old != Some(page) && (!again || old.is_none_or(mine)) {
                    match &me.who.program {
                        Some(p) if !p.name.is_empty() => {
                            me.log(&format!("controls the computer now, as {:?}", p.name));
                        }
                        _ => me.log("controls the computer now"),
                    }
                    let person =
                        |p: &PageId| self.pages.get(p).is_some_and(|p| p.who.program.is_none());
                    if me.who.program.is_none() || old.is_none() {
                        self.lent = None;
                    } else if old.as_ref().is_some_and(person) {
                        self.lent = old;
                    }
                    self.give_control(Some(page));
                }
            }
            ToHub::Heard { page, role } => {
                if let Some(p) = self.pages.get_mut(&page) {
                    p.heard = role;
                }
                let heard = self.has_heard(self.controller());
                self.show_desk(|d| d.heard = heard);
            }
            // The page may not know yet that it has lost control, so this is no reason to close it.
            ToHub::Input { page, .. }
            | ToHub::Press { page, .. }
            | ToHub::Supply { page, .. }
            | ToHub::Insert { page, .. }
            | ToHub::Eject { page, .. }
            | ToHub::Quality { page, .. }
            | ToHub::CapsOff { page, .. }
            | ToHub::CapsBack { page }
                if self.controller() != Some(page) => {}
            ToHub::Input { .. } if !self.desk.borrow().heard => {}
            ToHub::Input { event, .. } => {
                if self.input.as_mut().is_some_and(|i| i.refuses(&event, now)) {
                    return;
                }
                self.held.note(&event, now);
                self.wiggle.used(now);
                self.pass_on(event);
            }
            ToHub::CapsOff { seen, .. } => {
                // It will not come any more.
                if self.pressed_caps.is_none_or(|t| now > t + CAPS) {
                    self.show_desk(|d| d.caps_to = None);
                }
                let d = self.desk.borrow().clone();
                if d.heard && d.caps_to.is_none() && d.caps() == Some(true) {
                    self.owes_caps = true;
                    self.press_caps(false);
                }
                let _ = seen.send(());
            }
            ToHub::CapsBack { .. } => self.caps_back(),
            ToHub::Press { page, press } => {
                if let Some(p) = self.pages.get(&page) {
                    p.log(&format!("asks for a {press:?} press"));
                }
                let press = ToInput::Press(press);
                if self.desk.borrow().heard
                    && !self.input.as_mut().is_some_and(|i| i.refuses(&press, now))
                {
                    self.pass_on(press);
                }
            }
            ToHub::Supply { page, ask } => {
                if let Some(p) = self.pages.get(&page) {
                    p.log(&match ask {
                        SupplyAsk::Switch(true) => "switches the power supply on".to_owned(),
                        SupplyAsk::Switch(false) => "switches the power supply off".to_owned(),
                        SupplyAsk::AfterCut(a) => {
                            format!("sets the power supply after a power cut: {a:?}")
                        }
                    });
                }
                let ask = ToInput::Supply(ask);
                if self.desk.borrow().heard
                    && !self.input.as_mut().is_some_and(|i| i.refuses(&ask, now))
                {
                    self.pass_on(ask);
                }
            }
            ToHub::Small(room) => {
                self.room = room;
                self.small.send_replace(None);
            }
            ToHub::PressHere(press) => {
                // No page has to know this role, because none is involved.
                let press = ToInput::Press(press);
                if !self.input.as_mut().is_some_and(|i| i.refuses(&press, now)) {
                    self.pass_on(press);
                }
            }
            ToHub::Insert {
                page,
                image,
                cd,
                file,
            } => {
                if let Some(p) = self.pages.get(&page) {
                    p.log(&format!("inserts {}", image.name()));
                }
                let Some(file) = file else {
                    return self.drive_problem();
                };
                self.tell_drive(&ToDrive::Insert { image, cd }, Some(&file));
            }
            ToHub::Eject { page, force } => {
                if let Some(p) = self.pages.get(&page) {
                    p.log(if force { "ejects by force" } else { "ejects" });
                }
                self.tell_drive(&ToDrive::Eject { force }, None);
            }
            ToHub::Quality { page, quality } => {
                if let Some(p) = self.pages.get(&page) {
                    p.log(&format!("chooses: {}", quality.name()));
                }
                self.show_desk(|d| d.quality = d.quality.and(Some(quality)));
            }
            ToHub::DriveRole(s) => {
                self.drive = Some(s);
                self.show_desk(|d| d.drive = None);
            }
            ToHub::VideoStuck(is) => self.show(|screen| screen.stuck = is),
            ToHub::VideoRole(s) => {
                let (from, to) = s.into_split();
                self.video = Some(VideoRole {
                    from,
                    inbox: Inbox::default(),
                    to: RoleSender::new(to, 256),
                    started: false,
                    room: None,
                    quality: None,
                });
            }
            ToHub::InputRole(s) => {
                let (from, to) = s.into_split();
                self.input = Some(InputRole {
                    from,
                    inbox: Inbox::default(),
                    to: RoleSender::new(to, TEXT),
                    owes_release: false,
                    answers: false,
                    behind: None,
                });
                // A new role has nothing down. The page repeats what is still held.
                self.held = Held::default();
                self.owes_caps = false;
                self.show_desk(|d| {
                    d.role = d.role.wrapping_add(1);
                    (d.ready, d.heard) = (false, false);
                });
                self.no_input();
            }
        }
    }

    fn leave(&mut self, page: PageId) {
        let Some(p) = self.pages.remove(&page) else {
            return;
        };
        if let Some(v) = &p.viewer {
            ended(v);
        }
        if self.controller() == Some(page) {
            let back = self.lent.take().filter(|p| self.pages.contains_key(p));
            if let Some(p) = back.and_then(|p| self.pages.get(&p)) {
                p.log("controls the computer again");
            }
            self.give_control(back);
        }
    }

    /// Whether one more page of this user can be open. For an administrator with a browser another one goes if it has to.
    fn has_room(&mut self, who: &Who, administrator: bool) -> bool {
        let of = |user: &str| self.pages.values().filter(|p| p.who.user == user).count();
        if !administrator && of(&who.user) >= PAGES_USER {
            return false;
        }
        if self.pages.len() < PAGES_MAX {
            return true;
        }
        if !administrator || who.program.is_some() {
            return false;
        }
        let control = self.controller();
        let first = self.pages.iter().min_by_key(|(id, p)| {
            // The numbers only go up, so the lowest is the oldest.
            let many = std::cmp::Reverse(of(&p.who.user));
            (p.administrator, control == Some(**id), many, **id)
        });
        if let Some((id, p)) = first.map(|(id, p)| (*id, p)) {
            p.log("loses the place to an administrator, because too many pages are open");
            self.leave(id);
        }
        true
    }

    fn controller(&self) -> Option<PageId> {
        self.desk.borrow().controller
    }

    fn has_heard(&self, page: Option<PageId>) -> bool {
        let page = page.and_then(|p| self.pages.get(&p));
        page.is_some_and(|p| p.heard == self.desk.borrow().role)
    }

    /// Whoever had control before leaves nothing down.
    fn give_control(&mut self, page: Option<PageId>) {
        self.release();
        self.caps_back();
        let heard = self.has_heard(page);
        let who = page.and_then(|p| self.pages.get(&p)).map(|p| p.who.clone());
        self.show_desk(|d| (d.controller, d.heard, d.who) = (page, heard, who));
        self.note_use(page, Instant::now());
    }

    fn show_who(&self) {
        let page = self.controller().and_then(|p| self.pages.get(&p));
        let who = page.map(|p| p.who.clone());
        self.show_desk(|d| d.who = who);
    }

    fn note_use(&mut self, page: Option<PageId>, now: Instant) {
        let used = *self.used.borrow();
        // Until now somebody had it.
        if let (Some(_), Some(last)) = (used.control, &mut self.last_control) {
            last.2 = now;
        }
        let user = page.and_then(|p| self.pages.get(&p)).map(|p| &p.user);
        let control = user.map(|user| match &self.last_control {
            Some((last, since, until)) if last == user && now < *until + SAME => (*since, false),
            _ => (now, true),
        });
        if let (Some(user), Some((since, _))) = (user, control) {
            self.last_control = Some((user.clone(), since, now));
        }
        self.used.send_if_modified(|u| {
            u.control = control.map(|c| c.0);
            let new = control.is_some_and(|c| c.1);
            u.taken = u.taken.wrapping_add(new.into());
            *u != used
        });
    }

    fn release(&mut self) {
        self.held = Held::default();
        self.pass_on(ToInput::Release);
    }

    /// Nothing else must be down.
    fn press_caps(&mut self, to: bool) {
        for keys in [[CAPS_LOCK, 0, 0, 0, 0, 0], [0; 6]] {
            self.pass_on(ToInput::Keyboard { modifiers: 0, keys });
        }
        self.pressed_caps = Some(Instant::now());
        self.show_desk(|d| d.caps_to = Some(to));
    }

    /// Only when the computer says that it is off. Otherwise this would do the opposite.
    fn caps_back(&mut self) {
        let owes = std::mem::take(&mut self.owes_caps);
        if owes && self.desk.borrow().caps() == Some(false) {
            self.press_caps(true);
        } else {
            self.show_desk(|d| d.caps_to = d.caps_to.filter(|to| *to));
        }
    }

    fn pass_on(&mut self, m: ToInput) {
        let Some(i) = &mut self.input else { return };
        let first = i.owes_release && m != ToInput::Release;
        let mut result = Ok(());
        if first {
            result = i.to.send(ToInput::Release);
        }
        match result.and_then(|()| i.to.send(m)) {
            Ok(()) => i.owes_release = false,
            Err(TrySendError::Full(_)) => {
                i.owes_release = true;
                if i.behind.is_none() {
                    crate::log("the input role is too slow, so keys or mouse movements get lost");
                    i.behind = Some(Instant::now());
                    self.show_desk(|d| d.ready = false);
                }
            }
            Err(TrySendError::Closed(_)) => self.lose_input(),
        }
    }

    fn lose_input(&mut self) {
        self.input = None;
        self.no_input();
    }

    fn no_input(&self) {
        self.show_desk(|d| {
            (d.ready, d.power, d.usb) = (false, None, None);
            (d.locks, d.caps_to, d.supply) = (None, None, None);
        });
    }

    fn tell_drive(&mut self, m: &ToDrive, file: Option<&File>) {
        let Some(d) = &self.drive else { return };
        if let Err(e) = media::send(d, m, file.map(AsFd::as_fd)) {
            crate::log(&format!("the drive does not answer: {e}"));
            self.drive_problem();
        }
    }

    fn drive_problem(&self) {
        self.show_desk(|d| {
            if let Some(d) = &mut d.drive {
                d.problem = Some(Problem::Image);
            }
        });
    }

    fn drive_data(&mut self) {
        let Some(d) = &self.drive else { return };
        let state = match d.try_io(Interest::READABLE, || media::receive_state(d)) {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return,
            Ok(Some(s)) => Some(s),
            Ok(None) => None,
            Err(e) => {
                crate::log(&format!("the drive role sent something wrong: {e}"));
                None
            }
        };
        if state.is_none() {
            self.drive = None;
        }
        self.show_desk(|d| d.drive = state);
    }

    fn input_data(&mut self, read: io::Result<usize>) {
        if matches!(read, Ok(1..)) {
            loop {
                let Some(i) = &mut self.input else { return };
                match i.inbox.next() {
                    Ok(Some(FromInput::Power(p))) => {
                        i.answers = true;
                        let ready = i.is_ready();
                        let light = p.map(|p| p.computer);
                        self.show_desk(|d| (d.ready, d.power, d.light) = (ready, p, light));
                    }
                    Ok(Some(FromInput::Usb(u))) => self.show_desk(|d| d.usb = u),
                    Ok(Some(FromInput::Supply(s))) => self.show_desk(|d| d.supply = s),
                    Ok(Some(FromInput::Locks(l))) => self.show_desk(|d| {
                        d.locks = l;
                        d.caps_to = d.caps_to.filter(|to| d.caps() == Some(!to));
                    }),
                    Ok(None) => return,
                    Err(e) => {
                        crate::log(&format!("the input role sent something wrong: {e}"));
                        break;
                    }
                }
            }
        }
        self.lose_input();
    }

    fn show_desk(&self, change: impl FnOnce(&mut Desk)) {
        let signal = self.screen.borrow().signal;
        self.desk.send_if_modified(|desk| {
            let old = desk.clone();
            change(desk);
            if let (Some(p), Some(light)) = (&mut desk.power, desk.light) {
                let picture = matches!(signal, Signal::Active { .. } | Signal::Unusable(_));
                p.computer = light.checked(picture || desk.usb == Some(Usb::Ready));
            }
            *desk != old
        });
    }

    fn receive(&mut self, now: Instant) {
        let mut buf = [0; 2048];
        // Not without end: other work must also get its turn.
        for _ in 0..64 {
            let (n, from) = match self.udp.try_recv_from(&mut buf) {
                Ok(r) => r,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return,
                // Errors of earlier packets that could not be delivered arrive here too.
                Err(_) => continue,
            };
            // Addresses that are only valid on one cable keep the number of the connection: without it nothing can be sent there.
            let from = match from.ip().to_canonical() {
                IpAddr::V4(ip) => (ip, from.port()).into(),
                IpAddr::V6(_) => from,
            };
            let data = &buf[..n];
            let viewer = self
                .pages
                .values_mut()
                .filter_map(|p| p.viewer.as_mut())
                .find(|v| v.accepts(from, data, now));
            if let Some(v) = viewer {
                v.receive(from, data, now);
            }
        }
    }

    fn video_data(&mut self, read: io::Result<usize>, now: Instant) {
        if matches!(read, Ok(1..)) {
            loop {
                let Some(v) = &mut self.video else { return };
                match v.inbox.next() {
                    Ok(Some(FromVideo::Signal(s))) => {
                        self.show(|screen| screen.signal = s);
                        if !matches!(s, Signal::Active { .. }) {
                            self.small.send_replace(None);
                        }
                    }
                    Ok(Some(FromVideo::Sent(fps))) => {
                        self.show(|screen| screen.sent = fps);
                    }
                    Ok(Some(FromVideo::Picture(p))) => self.picture(p, now),
                    // One can still be on its way when nobody wants it any more.
                    Ok(Some(FromVideo::Small(s))) if self.room.is_some() => {
                        self.small.send_replace(Some(Arc::new(s)));
                    }
                    Ok(Some(FromVideo::Small(_))) => {}
                    Ok(None) => return,
                    Err(e) => {
                        crate::log(&format!("the video role sent something wrong: {e}"));
                        break;
                    }
                }
            }
        }
        self.video = None;
        self.small.send_replace(None);
        // Only the starting process knows whether that is over.
        self.show(|screen| {
            *screen = Screen {
                stuck: screen.stuck,
                ..Screen::default()
            }
        });
    }

    fn show(&self, change: impl FnOnce(&mut Screen)) {
        let new = self.screen.send_if_modified(|screen| {
            let old = *screen;
            change(screen);
            *screen != old
        });
        if new {
            // What the power light says is compared with it.
            self.show_desk(|_| ());
        }
    }

    fn picture(&mut self, p: Picture, now: Instant) {
        self.last_picture = now;
        self.made.add(p.data.len());
        if p.complete {
            self.last_complete = Some(now);
            // Who still needs one asks again.
            self.wanted = Wanted::No;
        }
        let mut direct = None;
        let alone = self.watching <= 1;
        for page in self.pages.values_mut().filter(|page| page.direct) {
            if page.need_complete && !p.complete {
                page.ask(&mut self.wanted, alone, now);
                continue;
            }
            let bytes = direct.get_or_insert_with(|| {
                let mut b = Vec::with_capacity(p.data.len() + 9);
                b.push(p.complete.into());
                b.extend_from_slice(&p.time.to_le_bytes());
                b.extend_from_slice(&p.data);
                Bytes::from(b)
            });
            let picture = Direct {
                complete: p.complete,
                made: now,
                message: bytes.clone(),
            };
            page.need_complete = page.pictures.try_send(picture).is_err();
        }
        let data: Arc<[u8]> = p.data.into();
        for v in self
            .pages
            .values_mut()
            .filter_map(|page| page.viewer.as_mut())
        {
            v.send(&data, p.complete, p.time, now);
        }
    }

    /// What has to be done after anything happened.
    fn after(&mut self, now: Instant) {
        let alone = self.watching <= 1;
        for p in self.pages.values_mut() {
            if let Some(v) = &mut p.viewer {
                if now >= v.next_wake() {
                    v.wake(now);
                }
                let asks = v.take_request();
                if v.is_gone() {
                    ended(v);
                    p.viewer = None;
                }
                if asks {
                    p.ask(&mut self.wanted, alone, now);
                }
            }
        }
        let silent = self.held.since().is_some_and(|t| now >= t + HOLD);
        if silent {
            self.held = Held::default();
            self.pass_on(ToInput::Silent);
        }
        if self.input.as_ref().is_some_and(|i| i.owes_release) {
            self.release();
        }
        if let Some(i) = self.input.as_mut().filter(|i| i.behind.is_some()) {
            i.catches_up(now);
            let ready = i.is_ready();
            self.show_desk(|d| d.ready = ready);
        }
        let (usb, ready) = {
            let d = self.desk.borrow();
            (d.usb, d.ready)
        };
        let holds = self.held.since().is_some() || !ready;
        if let Some(m) = self.wiggle.step(usb, holds, now) {
            self.pass_on(m);
        }
        self.control_video(now);
        self.send_packets(now);
    }

    fn control_video(&mut self, now: Instant) {
        let watching = self.pages.values().filter(|p| p.watches()).count();
        if watching != self.watching {
            self.watching = watching;
            crate::log(&format!("{watching} watching"));
            let viewers = watching.try_into().unwrap_or(u8::MAX);
            self.used.send_modify(|u| u.viewers = viewers);
        }
        let watched = watching > 0;
        let may_request = self.next_request().is_none_or(|t| now >= t);
        let quality = self.desk.borrow().quality;
        let Some(v) = &mut self.video else { return };
        let mut ok = true;
        // A new role hears it before anything else.
        if let Some(q) = quality
            && v.next_choice(quality, now).is_some_and(|t| now >= t)
        {
            v.quality = Some((q, now));
            ok = v.to.send(ToVideo::Quality(q)).is_ok();
        }
        if v.room != self.room {
            v.room = self.room;
            ok &= v.to.send(ToVideo::Small(self.room)).is_ok();
        }
        if watched != v.started {
            v.started = watched;
            let m = if watched {
                ToVideo::Start
            } else {
                ToVideo::Stop
            };
            ok &= v.to.send(m).is_ok();
            self.last_request = Some(now);
            self.last_picture = now;
            self.wanted = Wanted::No;
        } else if !watched {
            self.wanted = Wanted::No;
        } else if self.wanted != Wanted::No && may_request {
            ok &= v.to.send(ToVideo::Keyframe).is_ok();
            self.last_request = Some(now);
            self.wanted = Wanted::No;
        }
        if !ok {
            self.video = None;
        }
        let missing = ok && watched && now >= self.last_picture + MISSING;
        self.show(|screen| {
            screen.missing = missing && matches!(screen.signal, Signal::Active { .. })
        });
    }

    fn send_packets(&mut self, now: Instant) {
        if self.blocked {
            return;
        }
        for v in self.pages.values_mut().filter_map(|p| p.viewer.as_mut()) {
            loop {
                let (packets, to) = v.packets(self.group, now);
                let count = packets.len();
                let to = match to.ip() {
                    IpAddr::V4(ip) if self.v6 => {
                        SocketAddr::new(ip.to_ipv6_mapped().into(), to.port())
                    }
                    _ => to,
                };
                let result = match packets[..] {
                    [] => break,
                    [one] => self.udp.try_send_to(one, to).map(|_| ()),
                    _ => send::group(&self.udp, &packets, to),
                };
                match result {
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        self.blocked = true;
                        return;
                    }
                    Err(e) if count > 1 && cannot_group(&e) => {
                        crate::log(&format!("packets go one by one, the kernel says: {e}"));
                        self.group = 1;
                    }
                    // Sent, or it cannot be sent at all.
                    _ => v.sent(count, now),
                }
            }
        }
    }
}

/// The kernel or the network card cannot do it, whatever the address is.
fn cannot_group(e: &io::Error) -> bool {
    use rustix::io::Errno;
    let e = Errno::from_io_error(e);
    [Errno::INVAL, Errno::IO, Errno::OPNOTSUPP, Errno::NOPROTOOPT]
        .into_iter()
        .any(|known| e == Some(known))
}

/// For the log. Only we know whether anything came from the browser.
fn reason(why: NoRtc, viewer: Option<&Viewer>, offered: Option<SocketAddr>) -> String {
    let at = offered.map_or(String::new(), |a| format!(" to {a}"));
    match (why, viewer) {
        (NoRtc::None, _) => "the browser does not have it".into(),
        (NoRtc::Refused, _) => "its offer did not work".into(),
        (NoRtc::Answer, _) => "the browser did not take our answer".into(),
        (NoRtc::Udp, Some(v)) if !v.was_heard() => {
            format!("no packet over UDP came from the browser{at}")
        }
        (NoRtc::Udp, Some(_)) => format!("packets over UDP came{at}, but no connection"),
        (NoRtc::Udp, None) => "the connection over UDP ended".into(),
        (NoRtc::Picture, _) => "it is connected, but the browser showed no picture".into(),
    }
}

fn ended(v: &Viewer) {
    let p = v.protected();
    crate::log(&format!(
        "a viewer ended; packets protected by the chip: {}, in software: {}, thrown away: {}; pictures skipped for a slow network: {}",
        p.chip,
        p.software,
        v.dropped(),
        v.skipped()
    ));
}
