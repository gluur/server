//! Connects the open pages with the video and input roles, and sends the video over WebRTC.

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Bytes;
use gluur_core::board::{OpenPacketCrypto, PACKETS};
use gluur_core::input::ToInput;
use gluur_core::link::{Inbox, Message, encode};
use gluur_core::video::{FromVideo, Picture, Signal, ToVideo};
use gluur_rtc::Viewer;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UdpSocket;
use tokio::net::UnixStream;
use tokio::net::unix::OwnedReadHalf;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant as TokioInstant;

use crate::send;

/// Pages that can be open at the same time.
pub const PAGES_MAX: usize = 8;
/// Pictures that may wait for a page without WebRTC: about half a second.
pub const PICTURES_WAITING: usize = 15;
/// A page repeats held keys every second. When that stops, for example because its network is gone, let go of them:
/// otherwise the attached computer would see a key that is held forever.
const HOLD: Duration = Duration::from_secs(3);
/// Do not ask the video role for complete pictures more often than this.
const REQUEST: Duration = Duration::from_millis(250);

pub type PageId = u64;

pub enum ToHub {
    Join {
        page: PageId,
        pictures: mpsc::Sender<Bytes>,
        accepted: oneshot::Sender<bool>,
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
    /// Send pictures over the page's own connection instead of WebRTC.
    Direct {
        page: PageId,
    },
    Input {
        page: PageId,
        event: ToInput,
    },
    VideoRole(UnixStream),
    InputRole(UnixStream),
}

struct Page {
    pictures: mpsc::Sender<Bytes>,
    viewer: Option<Viewer>,
    direct: bool,
    /// The direct connection lost a picture and waits for a complete one.
    need_complete: bool,
    /// When a key or button that is held was last confirmed.
    held: Option<Instant>,
}

impl Page {
    fn watches(&self) -> bool {
        self.direct || self.viewer.as_ref().is_some_and(Viewer::is_connected)
    }
}

/// Sends messages to a role from a task of its own, so that a slow role does not hold up the hub.
struct RoleSender<M>(mpsc::Sender<M>);

impl<M: Message + Send + Sync + 'static> RoleSender<M> {
    fn new(mut to: impl tokio::io::AsyncWrite + Unpin + Send + 'static) -> Self {
        let (tx, mut rx) = mpsc::channel::<M>(256);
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

    /// `false` if the role is gone or does not read any more.
    fn send(&self, m: M) -> bool {
        self.0.try_send(m).is_ok()
    }
}

struct VideoRole {
    from: OwnedReadHalf,
    inbox: Inbox<FromVideo>,
    to: RoleSender<ToVideo>,
    started: bool,
}

pub struct Hub {
    commands: mpsc::Receiver<ToHub>,
    udp: UdpSocket,
    /// The socket takes IPv6 addresses, also for IPv4.
    v6: bool,
    port: u16,
    signal: watch::Sender<Signal>,
    pages: HashMap<PageId, Page>,
    video: Option<VideoRole>,
    input: Option<RoleSender<ToInput>>,
    /// The socket is full; wait until it takes packets again.
    blocked: bool,
    want_complete: bool,
    last_request: Option<Instant>,
    crypto: Option<OpenPacketCrypto>,
    /// Packets for one call at most.
    group: usize,
    /// Pages that watch.
    watching: usize,
}

enum Happened {
    Command(Option<ToHub>),
    Packets,
    CanSend,
    Video(io::Result<usize>),
    Time,
}

impl Hub {
    pub fn new(
        commands: mpsc::Receiver<ToHub>,
        udp: UdpSocket,
        signal: watch::Sender<Signal>,
        crypto: Option<OpenPacketCrypto>,
        groups: bool,
    ) -> io::Result<Self> {
        let local = udp.local_addr()?;
        Ok(Hub {
            commands,
            v6: local.is_ipv6(),
            port: local.port(),
            udp,
            signal,
            pages: HashMap::new(),
            video: None,
            input: None,
            blocked: false,
            want_complete: false,
            last_request: None,
            crypto,
            group: if groups { PACKETS } else { 1 },
            watching: 0,
        })
    }

    pub async fn run(mut self) {
        loop {
            let happened = self.wait().await;
            let now = Instant::now();
            match happened {
                Happened::Command(Some(c)) => self.command(c, now),
                Happened::Command(None) => return,
                Happened::Packets => self.receive(now),
                Happened::CanSend => self.blocked = false,
                Happened::Video(r) => self.video_data(r, now),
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
        tokio::select! {
            // Commands first: they are small and include the keyboard.
            biased;
            c = self.commands.recv() => Happened::Command(c),
            _ = self.udp.readable() => Happened::Packets,
            _ = self.udp.writable(), if self.blocked => Happened::CanSend,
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
            if let Some(t) = p.held {
                next = next.min(t + HOLD);
            }
        }
        if let (true, Some(t)) = (self.want_complete, self.last_request) {
            next = next.min(t + REQUEST);
        }
        next
    }

    fn command(&mut self, c: ToHub, now: Instant) {
        match c {
            ToHub::Join {
                page,
                pictures,
                accepted,
            } => {
                let ok = self.pages.len() < PAGES_MAX;
                if ok {
                    let p = Page {
                        pictures,
                        viewer: None,
                        direct: false,
                        need_complete: true,
                        held: None,
                    };
                    self.pages.insert(page, p);
                }
                let _ = accepted.send(ok);
            }
            ToHub::Leave { page } => {
                if let Some(p) = self.pages.remove(&page) {
                    if let Some(v) = &p.viewer {
                        ended(v);
                    }
                    if p.held.is_some() {
                        self.release();
                    }
                }
            }
            ToHub::Offer {
                page,
                sdp,
                reached,
                answer,
            } => {
                let result = self.pages.get_mut(&page).and_then(|p| {
                    let local = SocketAddr::new(reached, self.port);
                    let (viewer, sdp) = Viewer::new(&sdp, local, self.crypto, now).ok()?;
                    p.viewer = Some(viewer);
                    p.direct = false;
                    Some(sdp)
                });
                let _ = answer.send(result);
            }
            ToHub::Direct { page } => {
                if let Some(p) = self.pages.get_mut(&page) {
                    p.viewer = None;
                    p.direct = true;
                    p.need_complete = true;
                    self.want_complete = true;
                }
            }
            ToHub::Input { page, event } => {
                let Some(p) = self.pages.get_mut(&page) else {
                    return;
                };
                p.held = event.holds().then_some(now);
                if self.input.as_ref().is_some_and(|i| !i.send(event)) {
                    self.input = None;
                }
            }
            ToHub::VideoRole(s) => {
                let (from, to) = s.into_split();
                self.video = Some(VideoRole {
                    from,
                    inbox: Inbox::default(),
                    to: RoleSender::new(to),
                    started: false,
                });
            }
            ToHub::InputRole(s) => self.input = Some(RoleSender::new(s)),
        }
    }

    fn release(&mut self) {
        if let Some(i) = &self.input {
            i.send(ToInput::Release);
        }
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
            let from = SocketAddr::new(from.ip().to_canonical(), from.port());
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
                        self.signal
                            .send_if_modified(|old| std::mem::replace(old, s) != s);
                    }
                    Ok(Some(FromVideo::Picture(p))) => self.picture(p, now),
                    Ok(None) => return,
                    Err(e) => {
                        crate::log(&format!("the video role sent something wrong: {e}"));
                        break;
                    }
                }
            }
        }
        self.video = None;
        self.signal
            .send_if_modified(|old| std::mem::take(old) != Signal::None);
    }

    fn picture(&mut self, p: Picture, now: Instant) {
        let mut direct = None;
        for page in self.pages.values_mut().filter(|page| page.direct) {
            if page.need_complete && !p.complete {
                continue;
            }
            let bytes = direct.get_or_insert_with(|| {
                let mut b = Vec::with_capacity(p.data.len() + 9);
                b.push(p.complete.into());
                b.extend_from_slice(&p.time.to_le_bytes());
                b.extend_from_slice(&p.data);
                Bytes::from(b)
            });
            page.need_complete = page.pictures.try_send(bytes.clone()).is_err();
            self.want_complete |= page.need_complete;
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
        let mut release = false;
        for p in self.pages.values_mut() {
            if let Some(v) = &mut p.viewer {
                if now >= v.next_wake() {
                    v.wake(now);
                }
                self.want_complete |= v.take_request();
                if v.is_gone() {
                    ended(v);
                    p.viewer = None;
                }
            }
            if p.held.is_some_and(|t| now >= t + HOLD) {
                p.held = None;
                release = true;
            }
        }
        if release {
            self.release();
        }
        self.control_video(now);
        self.send_packets();
    }

    fn control_video(&mut self, now: Instant) {
        let watching = self.pages.values().filter(|p| p.watches()).count();
        if watching != self.watching {
            self.watching = watching;
            crate::log(&format!("{watching} watching"));
        }
        let watched = watching > 0;
        let Some(v) = &mut self.video else { return };
        let mut ok = true;
        if watched != v.started {
            v.started = watched;
            ok = v.to.send(if watched {
                ToVideo::Start
            } else {
                ToVideo::Stop
            });
            self.last_request = Some(now);
            self.want_complete = false;
        } else if !watched {
            self.want_complete = false;
        } else if self.want_complete && self.last_request.is_none_or(|t| now >= t + REQUEST) {
            ok = v.to.send(ToVideo::Keyframe);
            self.last_request = Some(now);
            self.want_complete = false;
        }
        if !ok {
            self.video = None;
        }
    }

    fn send_packets(&mut self) {
        if self.blocked {
            return;
        }
        for v in self.pages.values_mut().filter_map(|p| p.viewer.as_mut()) {
            loop {
                let (packets, to) = v.packets(self.group);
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
                    _ => v.sent(count),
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

fn ended(v: &Viewer) {
    let p = v.protected();
    crate::log(&format!(
        "a viewer ended; packets protected by the chip: {}, in software: {}, thrown away: {}",
        p.chip,
        p.software,
        v.dropped()
    ));
}
