//! The connection of an open page: keys and mouse in, screen out.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::ws::{CloseFrame, Message, WebSocket};
use futures_util::{SinkExt, StreamExt};
use gluur_core::input::ToInput;
use gluur_core::media::{Image, Problem};
use gluur_core::power::{AfterCut, Busy, Computer, Press, SupplyAsk, Usb};
use gluur_core::sizes::COMMON;
use gluur_core::video::{Quality, Signal, Why};
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::{Instant, interval, sleep_until, timeout};

use crate::App;
use crate::auth::SignedIn;
use crate::hub::{Desk, Direct, NoRtc, PICTURES_WAITING, PageId, Screen, ToHub, Who};
use crate::layouts::Strokes;
use crate::rights::{Need, Rights};
use crate::typing::{self, End};

/// The largest message from a page. An offer is a few kilobytes.
pub const MESSAGE_MAX: usize = 32 * 1024;
const PING: Duration = Duration::from_secs(10);
const SILENCE: Duration = Duration::from_secs(35);
/// A page that does not take a message for this long is gone.
const SEND: Duration = Duration::from_secs(10);

/// A picture without WebRTC may wait this long, and what sending the last complete picture took on top, up to [`LARGE`]. Then pictures are
/// skipped until the next complete one.
const LATE: Duration = Duration::from_millis(500);
const LARGE: Duration = Duration::from_secs(1);

/// A page that does not say in this time that it knows of a new input role has to connect again, and then it is new for that role. This is
/// for a page of an older version that is still open after an update, because it does not know that question.
const HEARD: Duration = Duration::from_secs(10);

/// One that was stopped and may not have ended yet, and the next one.
const TEXTS: usize = 2;
/// How often a page hears how far its text is.
const PROGRESS: Duration = Duration::from_millis(200);

/// Close codes that the page knows.
const CLOSE_SESSION: u16 = 4001;
const CLOSE_FULL: u16 = 4002;
const CLOSE_BAD: u16 = 4003;
/// The login is still good, but the user may do more or less now.
const CLOSE_RIGHTS: u16 = 4004;

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
enum FromPage {
    Offer {
        sdp: String,
    },
    Direct {
        #[serde(default)]
        why: Option<NoRtc>,
    },
    /// Until WebRTC has a picture.
    Meanwhile,
    /// It has one.
    Webrtc,
    /// Take control, also from another page.
    Control,
    /// The page knows of this input role, and what it sends from now on is meant for it.
    Heard {
        role: u32,
    },
    /// Control again after a lost connection, unless somebody else has it.
    Resume,
    Press {
        press: PressName,
    },
    Insert {
        name: String,
        /// As a CD or as a USB disk.
        cd: bool,
    },
    Eject {
        /// Also when the computer has locked the drive.
        #[serde(default)]
        force: bool,
    },
    Quality {
        quality: QualityName,
    },
    /// Switches the supply of the computer.
    Supply {
        on: bool,
    },
    /// What the supply does after a power cut.
    Cut {
        after: AfterName,
    },
    /// Types a text that somebody pasted.
    Paste {
        /// The page chooses it, to know which text an answer is about.
        id: u32,
        /// The keyboard layout of the computer, from `layouts.js`.
        layout: String,
        text: String,
    },
    /// Ends that at once.
    Stop,
}

impl FromPage {
    fn needs(&self) -> Need {
        match self {
            FromPage::Offer { .. }
            | FromPage::Direct { .. }
            | FromPage::Meanwhile
            | FromPage::Webrtc => Need::All(Rights::WATCH),
            FromPage::Control | FromPage::Resume => Need::Any(Rights::CONTROL),
            FromPage::Heard { .. } => Need::Login,
            FromPage::Press { .. } | FromPage::Supply { .. } | FromPage::Cut { .. } => {
                Need::All(Rights::POWER)
            }
            FromPage::Insert { .. } | FromPage::Eject { .. } => Need::All(Rights::DRIVE),
            FromPage::Quality { .. } => Need::All(Rights::SETTINGS),
            FromPage::Paste { .. } | FromPage::Stop => Need::All(Rights::INPUT),
        }
    }
}

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
enum QualityName {
    Slow,
    Sharp,
    Smooth,
}

impl From<QualityName> for Quality {
    fn from(q: QualityName) -> Self {
        match q {
            QualityName::Slow => Quality::Slow,
            QualityName::Sharp => Quality::Sharp,
            QualityName::Smooth => Quality::Smooth,
        }
    }
}

#[derive(Deserialize, Serialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
enum PressName {
    Short,
    Long,
    Reset,
}

impl From<PressName> for Press {
    fn from(p: PressName) -> Self {
        match p {
            PressName::Short => Press::Short,
            PressName::Long => Press::Long,
            PressName::Reset => Press::Reset,
        }
    }
}

impl From<Press> for PressName {
    fn from(p: Press) -> Self {
        match p {
            Press::Short => PressName::Short,
            Press::Long => PressName::Long,
            Press::Reset => PressName::Reset,
        }
    }
}

#[derive(Deserialize, Serialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
enum AfterName {
    Off,
    On,
    Same,
}

impl From<AfterName> for AfterCut {
    fn from(a: AfterName) -> Self {
        match a {
            AfterName::Off => AfterCut::Off,
            AfterName::On => AfterCut::On,
            AfterName::Same => AfterCut::Same,
        }
    }
}

impl From<AfterCut> for AfterName {
    fn from(a: AfterCut) -> Self {
        match a {
            AfterCut::Off => AfterName::Off,
            AfterCut::On => AfterName::On,
            AfterCut::Same => AfterName::Same,
        }
    }
}

/// Who controls the computer, for somebody else.
#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct Other {
    /// It is no person with a browser.
    pub program: bool,
    /// The same user as whoever sees this.
    pub own: bool,
    /// The name of the user, or what the program calls itself.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The name of its token.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
}

impl Other {
    /// Names of users and tokens are only for those who manage users, and for the user themself. That of a program is no secret.
    pub fn new(who: &Who, sees: &SignedIn) -> Self {
        let own = who.user == sees.user;
        let knows = own || sees.rights.has(Rights::USERS);
        let (name, token) = match &who.program {
            None => (knows.then(|| who.person.clone()), None),
            Some(p) => (
                Some(p.name.clone()).filter(|n| !n.is_empty()),
                knows.then(|| p.token.clone()),
            ),
        };
        Other {
            program: who.program.is_some(),
            own,
            name,
            token,
        }
    }
}

/// What is on, as the lights of a keyboard show it.
#[derive(Serialize)]
struct Lights {
    num: bool,
    caps: bool,
    scroll: bool,
}

#[derive(Serialize)]
struct Drive {
    /// The name of the image.
    inserted: Option<String>,
    cd: bool,
    problem: Option<&'static str>,
    /// Images that are not smaller cannot be a CD.
    #[serde(rename = "cdLimit")]
    cd_limit: u64,
    /// An image can be taken out of a locked drive.
    #[serde(rename = "canForce")]
    can_force: bool,
}

#[derive(Serialize)]
struct Power {
    computer: &'static str,
    /// The press that goes on now.
    pressing: Option<PressName>,
    /// The next press has to wait.
    waiting: bool,
    /// Which buttons are connected.
    button: bool,
    reset: bool,
}

/// What a board in the supply of the computer measures, in thousandths.
#[derive(Serialize)]
struct Supply {
    /// `None`: the meter of the board does not answer, and the rest means nothing.
    on: Option<bool>,
    volts: i32,
    amps: i32,
    watts: i32,
    /// `None`: this board cannot do it.
    after: Option<AfterName>,
}

/// 0: nobody knows it.
#[derive(Serialize)]
struct Wrong {
    what: &'static str,
    width: u16,
    height: u16,
    fps: u16,
    /// A size that every board can show.
    instead: (u16, u16),
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum ToPage {
    Answer {
        sdp: String,
    },
    /// The offer was no good; the page should ask for a direct connection.
    Refused,
    /// How far a pasted text is.
    Typing {
        id: u32,
        done: usize,
        all: usize,
        /// `None`: it goes on.
        end: Option<End>,
    },
    Signal {
        /// It was measured. Without that, a width of 0 means nothing.
        known: bool,
        width: u16,
        height: u16,
        fps: u16,
        /// The computer sends something that the board cannot show.
        wrong: Option<Wrong>,
        /// There is a signal, but no picture comes.
        missing: bool,
        /// The video hardware does not answer.
        stuck: bool,
    },
    Control {
        /// This page has control.
        mine: bool,
        /// Another page has it.
        taken: bool,
        /// Who that is, as far as this user may know.
        who: Option<Other>,
        /// Keyboard and mouse work.
        ready: bool,
        /// The page answers with `heard` when this is another one than before.
        role: u32,
        /// When this changes, the device was updated, and the page loads itself again.
        version: String,
        /// `None`: no power buttons.
        power: Option<Power>,
        /// `None`: no board is in the supply of the computer.
        supply: Option<Supply>,
        /// `null`: the computer sees no keyboard and mouse.
        usb: Option<&'static str>,
        /// `None`: the computer has not said it.
        locks: Option<Lights>,
        /// `None`: no virtual drive.
        drive: Option<Drive>,
        /// `None`: nobody can choose the quality of the video.
        quality: Option<&'static str>,
    },
}

fn text(m: &ToPage) -> Message {
    Message::Text(serde_json::to_string(m).unwrap_or_default().into())
}

fn screen(s: Screen) -> Message {
    let (width, height, fps) = match s.signal {
        Signal::Unknown | Signal::None | Signal::Unusable(_) => (0, 0, 0),
        Signal::Active { width, height, fps } => (width, height, fps),
    };
    text(&ToPage::Signal {
        known: s.signal != Signal::Unknown,
        width,
        height,
        fps,
        wrong: match s.signal {
            Signal::Unusable(m) => Some(Wrong {
                what: match m.why {
                    Why::Signal => "signal",
                    Why::Size => "size",
                    Why::Rate => "rate",
                },
                width: m.size.map_or(0, |s| s.width),
                height: m.size.map_or(0, |s| s.height),
                fps: m.fps,
                instead: (COMMON[0].width, COMMON[0].height),
            }),
            _ => None,
        },
        missing: s.missing,
        stuck: s.stuck,
    })
}

fn desk(d: &Desk, page: PageId, sees: &SignedIn, version: &str) -> Message {
    text(&ToPage::Control {
        mine: d.controller == Some(page),
        taken: d.controller.is_some_and(|c| c != page),
        who: d
            .who
            .as_ref()
            .filter(|_| d.controller != Some(page))
            .map(|w| Other::new(w, sees)),
        // For all the others it only matters whether it is there.
        ready: d.ready && (d.heard || d.controller != Some(page)),
        role: d.role,
        version: version.to_owned(),
        power: d.power.map(|p| Power {
            computer: match p.computer {
                Computer::Unknown => "unknown",
                Computer::On => "on",
                Computer::Off => "off",
                Computer::Blinking => "blinking",
            },
            pressing: match p.busy {
                Busy::Pressing(p) => Some(p.into()),
                _ => None,
            },
            waiting: p.busy == Busy::Waiting,
            button: p.power,
            reset: p.reset,
        }),
        supply: d.supply.map(|s| Supply {
            on: s.on,
            volts: s.millivolts,
            amps: s.milliamps,
            watts: s.milliwatts,
            after: s.after_cut.map(Into::into),
        }),
        usb: d.usb.map(|u| match u {
            Usb::Unplugged => "unplugged",
            Usb::Asleep => "asleep",
            Usb::Ready => "ready",
            Usb::Quiet => "quiet",
        }),
        locks: d.locks.map(|l| Lights {
            num: l.num,
            caps: l.caps,
            scroll: l.scroll,
        }),
        drive: d.drive.as_ref().map(|d| Drive {
            inserted: d.inserted.as_ref().map(|(i, _)| i.name().to_owned()),
            cd: d.inserted.as_ref().is_some_and(|(_, cd)| *cd),
            problem: d.problem.map(|p| match p {
                Problem::Image => "image",
                Problem::CdSize => "cdSize",
                Problem::Locked => "locked",
            }),
            cd_limit: d.cd_limit,
            can_force: d.can_force,
        }),
        quality: d.quality.map(Quality::name),
    })
}

/// Keys and mouse, in the same layout as between the roles. The power buttons have a message of their own, and it is for us to
/// say that a page is silent.
fn event(data: &[u8]) -> Option<ToInput> {
    use gluur_core::link::Message;
    let mut fields = gluur_core::wire::Fields(data);
    let event = ToInput::read(&mut fields).ok()?;
    fields.end().ok()?;
    let own = matches!(
        event,
        ToInput::Press(_) | ToInput::Supply(_) | ToInput::Silent
    );
    (!own).then_some(event)
}

/// Which pictures are too old for a page without WebRTC.
#[derive(Default)]
struct Late {
    /// Pictures are skipped until a complete one.
    behind: bool,
    /// How long it took to send the last complete picture. Not how long it waited: then each one could make the next ones wait for longer.
    needed: Duration,
}

impl Late {
    fn takes(&mut self, complete: bool, age: Duration) -> bool {
        self.behind = !complete && (self.behind || age > LATE + self.needed);
        !self.behind
    }

    fn sent(&mut self, complete: bool, took: Duration) {
        if complete {
            self.needed = took.min(LARGE);
        }
    }
}

pub fn next_page() -> PageId {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

pub async fn run(
    app: Arc<App>,
    who: SignedIn,
    remote: IpAddr,
    local: SocketAddr,
    socket: WebSocket,
) {
    let page = next_page();
    let (mut out, mut incoming) = socket.split();
    let (pictures_in, mut pictures) = mpsc::channel::<Direct>(PICTURES_WAITING);
    let (replies_in, mut replies) = mpsc::channel::<Message>(4);
    let (accepted_in, accepted) = oneshot::channel();
    let (place, mut no_place) = oneshot::channel();
    let join = ToHub::Join {
        page,
        session: who.id.clone(),
        user: who.name.clone(),
        who: Who {
            user: who.user.clone(),
            person: who.person.clone(),
            program: None,
        },
        types: who.rights.has(Rights::INPUT),
        remote,
        pictures: pictures_in,
        accepted: accepted_in,
        administrator: who.rights.has(Rights::ALL),
        place,
    };
    if app.hub.send(join).await.is_err() {
        return;
    }
    let mut code = CLOSE_FULL;
    if let Ok(Some(joined)) = accepted.await {
        let heard = AtomicU32::new(joined);
        let answers = who.may(Need::Any(Rights::CONTROL));
        app.updates.used();
        let mut alive = who.alive.clone();
        let mut signals = app.screen.clone();
        signals.mark_changed();
        let mut desks = app.desk.clone();
        desks.mark_changed();

        let send = async {
            let mut ping = interval(PING);
            let mut late = Late::default();
            let version = app.updates.info.version.to_string();
            // The last role that the page was told of, and until when it can answer.
            let (mut told, mut until) = (joined, Instant::now());
            loop {
                let waits = answers && heard.load(Ordering::Relaxed) != told;
                let m = tokio::select! {
                    biased;
                    Some(m) = replies.recv() => m,
                    Ok(()) = signals.changed() => {
                        let s = *signals.borrow_and_update();
                        screen(s)
                    }
                    Ok(()) = desks.changed() => {
                        let d = desks.borrow_and_update().clone();
                        if told != d.role {
                            (told, until) = (d.role, Instant::now() + HEARD);
                        }
                        desk(&d, page, &who, &version)
                    }
                    // It may have answered since this began to wait.
                    () = sleep_until(until), if waits => {
                        if heard.load(Ordering::Relaxed) == told {
                            continue;
                        }
                        crate::log("a page does not know the new input role, so it must connect again");
                        return;
                    }
                    _ = ping.tick() => Message::Ping(Bytes::new()),
                    Some(p) = pictures.recv() => {
                        let made = Instant::from_std(p.made);
                        let was_behind = late.behind;
                        if !late.takes(p.complete, made.elapsed()) {
                            if !was_behind && app.hub.send(ToHub::Late { page }).await.is_err() {
                                return;
                            }
                            continue;
                        }
                        let start = Instant::now();
                        if !matches!(timeout(SEND, out.send(Message::Binary(p.message))).await, Ok(Ok(()))) {
                            return;
                        }
                        late.sent(p.complete, start.elapsed());
                        continue;
                    }
                    else => return,
                };
                if !matches!(timeout(SEND, out.send(m)).await, Ok(Ok(()))) {
                    return;
                }
            }
        };
        // A pasted text that is being typed. The number changes when it has to stop, and says why.
        let (texts_in, mut texts) = mpsc::channel::<(u32, Vec<Strokes>, u32)>(TEXTS);
        let (stop, stops) = watch::channel((0u32, End::Stopped));
        let waiting = AtomicUsize::new(0);
        let types = async {
            while let Some((id, keys, number)) = texts.recv().await {
                let (typed, all) = (AtomicUsize::new(0), keys.len());
                let so_far = |end| {
                    let done = typed.load(Ordering::Relaxed);
                    text(&ToPage::Typing { id, done, all, end })
                };
                let mut stops = stops.clone();
                let mut progress = interval(PROGRESS);
                let work = typing::paste(&app, page, &keys, &typed);
                tokio::pin!(work);
                let end = loop {
                    tokio::select! {
                        biased;
                        // Whoever stopped it has also released everything.
                        Ok(why) = async { stops.wait_for(|(n, _)| *n != number).await.map(|s| s.1) } => break why,
                        end = &mut work => {
                            if end != End::Done {
                                let event = ToInput::Release;
                                let _ = app.hub.send(ToHub::Input { page, event }).await;
                            }
                            break end;
                        }
                        // One less does not matter when the network is slow.
                        _ = progress.tick() => { let _ = replies_in.try_send(so_far(None)); }
                    }
                };
                waiting.fetch_sub(1, Ordering::Relaxed);
                if replies_in.send(so_far(Some(end))).await.is_err() {
                    return;
                }
            }
        };
        // Nothing of the text comes after this, and what waits for the computer is thrown away.
        let stop_typing = async |why| {
            if waiting.load(Ordering::Relaxed) > 0 {
                stop.send_modify(|s| *s = (s.0.wrapping_add(1), why));
                let event = ToInput::Release;
                let _ = app.hub.send(ToHub::Input { page, event }).await;
                // Before a key of the person.
                let _ = app.hub.send(ToHub::CapsBack { page }).await;
            }
        };
        let receive = async {
            let mut touched = Instant::now();
            // Pings are answered by the browser itself, so silence means that it is gone.
            while let Ok(Some(Ok(m))) = timeout(SILENCE, incoming.next()).await {
                if touched.elapsed() > Duration::from_secs(60) {
                    touched = Instant::now();
                    if !app.auth.touch(&who.id) {
                        return CLOSE_SESSION;
                    }
                }
                let command = match m {
                    // Our page does not send what the user may not do.
                    Message::Binary(_) if !who.rights.has(Rights::INPUT) => return CLOSE_BAD,
                    Message::Binary(b) => match event(&b) {
                        Some(event) => {
                            if typing::is_by_hand(&event) {
                                stop_typing(End::Keys).await;
                            }
                            ToHub::Input { page, event }
                        }
                        None => return CLOSE_BAD,
                    },
                    Message::Text(t) => match serde_json::from_str::<FromPage>(&t) {
                        Ok(m) if !who.may(m.needs()) => return CLOSE_BAD,
                        Ok(FromPage::Direct { why }) => ToHub::Direct { page, why },
                        Ok(FromPage::Meanwhile) => ToHub::Meanwhile { page },
                        Ok(FromPage::Webrtc) => ToHub::Webrtc { page },
                        Ok(FromPage::Control) => ToHub::Control { page, again: false },
                        Ok(FromPage::Heard { role }) => {
                            heard.store(role, Ordering::Relaxed);
                            ToHub::Heard { page, role }
                        }
                        Ok(FromPage::Resume) => ToHub::Control { page, again: true },
                        Ok(FromPage::Eject { force }) => ToHub::Eject { page, force },
                        Ok(FromPage::Quality { quality }) => ToHub::Quality {
                            page,
                            quality: quality.into(),
                        },
                        Ok(FromPage::Insert { name, cd }) => {
                            let Some(image) = Image::new(&name) else {
                                return CLOSE_BAD;
                            };
                            let file = app.images.open(&name).await.ok();
                            ToHub::Insert {
                                page,
                                image,
                                cd,
                                file,
                            }
                        }
                        Ok(FromPage::Press { press }) => ToHub::Press {
                            page,
                            press: press.into(),
                        },
                        Ok(FromPage::Supply { on }) => ToHub::Supply {
                            page,
                            ask: SupplyAsk::Switch(on),
                        },
                        Ok(FromPage::Cut { after }) => ToHub::Supply {
                            page,
                            ask: SupplyAsk::AfterCut(after.into()),
                        },
                        Ok(FromPage::Paste { id, layout, text }) => {
                            let Some(keys) = typing::keys(&layout, &text) else {
                                return CLOSE_BAD;
                            };
                            // Our page stops the first one before it sends the next.
                            if waiting.fetch_add(1, Ordering::Relaxed) >= TEXTS {
                                return CLOSE_BAD;
                            }
                            who.log("types a pasted text");
                            let number = stop.borrow().0;
                            if texts_in.send((id, keys, number)).await.is_err() {
                                return CLOSE_BAD;
                            }
                            continue;
                        }
                        Ok(FromPage::Stop) => {
                            stop_typing(End::Stopped).await;
                            continue;
                        }
                        Ok(FromPage::Offer { sdp }) => {
                            let (answer_in, answer) = oneshot::channel();
                            let reached = local.ip().to_canonical();
                            let offer = ToHub::Offer {
                                page,
                                sdp,
                                reached,
                                answer: answer_in,
                            };
                            if app.hub.send(offer).await.is_err() {
                                return CLOSE_BAD;
                            }
                            let reply = match answer.await {
                                Ok(Some(sdp)) => ToPage::Answer { sdp },
                                _ => ToPage::Refused,
                            };
                            if replies_in.send(text(&reply)).await.is_err() {
                                return CLOSE_BAD;
                            }
                            continue;
                        }
                        Err(_) => return CLOSE_BAD,
                    },
                    Message::Close(_) => return CLOSE_BAD,
                    Message::Ping(_) | Message::Pong(_) => continue,
                };
                if app.hub.send(command).await.is_err() {
                    return CLOSE_BAD;
                }
            }
            CLOSE_BAD
        };
        let both = async {
            tokio::select! {
                () = send => CLOSE_BAD,
                () = types => CLOSE_BAD,
                c = receive => c,
            }
        };
        code = tokio::select! {
            // First, so that nothing from a page counts once its session has ended.
            biased;
            _ = async { while alive.changed().await.is_ok() {} } => {
                if app.auth.touch(&who.id) { CLOSE_RIGHTS } else { CLOSE_SESSION }
            }
            _ = &mut no_place => CLOSE_FULL,
            c = both => c,
        };
        let _ = app.hub.send(ToHub::Leave { page }).await;
    }
    let _ = timeout(Duration::from_secs(1), out.send(close(code))).await;
}

fn close(code: u16) -> Message {
    Message::Close(Some(CloseFrame {
        code,
        reason: "".into(),
    }))
}

/// Tells a page that its login is gone, and nothing else.
pub async fn log_in_first(mut socket: WebSocket) {
    let _ = timeout(Duration::from_secs(1), socket.send(close(CLOSE_SESSION))).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_pictures_are_skipped_until_a_complete_one() {
        let ms = Duration::from_millis;
        let mut l = Late::default();
        assert!(l.takes(true, ms(900)) && l.takes(false, ms(400)));
        assert!(!l.takes(false, ms(600)) && !l.takes(false, ms(0)));
        assert!(l.takes(true, ms(0)) && l.takes(false, ms(0)));
        // What follows a complete picture had to wait for it.
        l.sent(true, ms(800));
        l.sent(false, ms(5000));
        assert!(l.takes(false, ms(1200)) && !l.takes(false, ms(1400)));
        // But not for ever.
        l.sent(true, ms(5000));
        assert!(l.takes(true, ms(0)) && l.takes(false, ms(1400)) && !l.takes(false, ms(1600)));
    }

    /// Fails when somebody adds a message and does not say here who may send it.
    #[test]
    fn every_message_against_every_permission() {
        let all = Rights::NAMES.map(|(_, name)| name);
        let table: [(&str, &str, &[&str]); 15] = [
            ("offer", r#","sdp":"""#, &["watch"]),
            ("direct", r#","why":"udp""#, &["watch"]),
            ("meanwhile", "", &["watch"]),
            ("webrtc", "", &["watch"]),
            ("control", "", &["input", "power", "drive", "settings"]),
            ("heard", r#","role":1"#, &all),
            ("resume", "", &["input", "power", "drive", "settings"]),
            ("press", r#","press":"short""#, &["power"]),
            ("insert", r#","name":"a.iso","cd":true"#, &["drive"]),
            ("eject", "", &["drive"]),
            ("quality", r#","quality":"slow""#, &["settings"]),
            ("supply", r#","on":false"#, &["power"]),
            ("cut", r#","after":"same""#, &["power"]),
            ("paste", r#","id":1,"layout":"us","text":"a""#, &["input"]),
            ("stop", "", &["input"]),
        ];
        // The parser itself knows all that there are.
        let error = serde_json::from_str::<FromPage>(r#"{"type":"?"}"#).err();
        let text = error.unwrap().to_string();
        let list = text.split_once("expected one of").unwrap().1;
        let known: Vec<_> = list.split('`').skip(1).step_by(2).collect();
        assert_eq!(known, table.map(|(name, ..)| name));
        for (name, more, may) in table {
            let m: FromPage =
                serde_json::from_str(&format!(r#"{{"type":"{name}"{more}}}"#)).unwrap();
            for (right, r) in Rights::NAMES {
                assert_eq!(m.needs().allows(right), may.contains(&r), "{name} with {r}");
            }
            assert!(m.needs().allows(Rights::ALL));
            assert_eq!(m.needs().allows(Rights::NONE), name == "heard");
        }
    }

    #[test]
    fn only_known_messages_are_accepted() {
        assert!(serde_json::from_str::<FromPage>(r#"{"type":"direct"}"#).is_ok());
        assert!(serde_json::from_str::<FromPage>(r#"{"type":"offer","sdp":"v=0"}"#).is_ok());
        for bad in [
            "",
            "1",
            "{}",
            r#"{"type":"x"}"#,
            r#"{"type":"offer"}"#,
            r#"{"type":"offer","sdp":"","x":1}"#,
            r#"{"type":"direct","why":"because"}"#,
            r#"{"type":"press"}"#,
            r#"{"type":"press","press":"forever"}"#,
            r#"{"type":"press","press":"short","seconds":60}"#,
            r#"{"type":"quality"}"#,
            r#"{"type":"quality","quality":"best"}"#,
            r#"{"type":"paste","id":1,"layout":"us"}"#,
            r#"{"type":"paste","layout":"us","text":"a"}"#,
            r#"{"type":"paste","id":1,"text":"a"}"#,
            r#"{"type":"quality","quality":"smooth","fps":240}"#,
        ] {
            assert!(serde_json::from_str::<FromPage>(bad).is_err(), "{bad}");
        }
        assert_eq!(event(&[3]), Some(ToInput::Release));
        for bad in [
            &[][..],
            &[3, 3],
            &[2, 0xff, 0, 0, 0, 0, 0],
            &[1; 9],
            &[4, 1],
            &[8],
        ] {
            assert_eq!(event(bad), None);
        }
    }
}
