//! One browser that watches over WebRTC.

use std::collections::VecDeque;
use std::fmt;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::crypto;
use str0m::change::SdpOffer;
use str0m::format::Codec;
use str0m::media::{MediaTime, Mid, Pt};
use str0m::net::{Protocol, Receive};
use str0m::rtp::Extension;
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc};

/// Packets wait at most this long. A longer queue only adds delay; a shorter one loses packets on short hiccups.
const QUEUE: Duration = Duration::from_millis(500);
/// A browser that did not connect by then will not connect at all.
const CONNECT: Duration = Duration::from_secs(20);

/// The offer cannot be used.
#[derive(Debug)]
pub struct Error(String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

fn error(e: impl fmt::Display) -> Error {
    Error(e.to_string())
}

struct Packet {
    queued: Instant,
    to: SocketAddr,
    data: Vec<u8>,
}

/// One WebRTC connection that sends the screen.
pub struct Viewer {
    rtc: Rtc,
    local: SocketAddr,
    video: Option<(Mid, Pt)>,
    created: Instant,
    connected: bool,
    gone: bool,
    /// Skip pictures until a complete one, because an earlier one was lost.
    need_complete: bool,
    /// The browser asked for a complete picture.
    asked: bool,
    next: Instant,
    queue: VecDeque<Packet>,
    /// Packets that were thrown away because they waited too long.
    dropped: u64,
}

impl Viewer {
    /// Answers the offer of a browser. `local` is the address at which the browser can reach our UDP socket.
    pub fn new(offer: &str, local: SocketAddr, now: Instant) -> Result<(Viewer, String), Error> {
        let offer = SdpOffer::from_sdp_string(offer).map_err(error)?;
        // "Lite" means that we only answer connection checks. The browser starts them, and we never send packets to
        // addresses that an offer happens to name.
        let mut rtc = Rtc::builder()
            .set_ice_lite(true)
            .clear_codecs()
            .enable_h264(true)
            .set_extension(5, Extension::PlayoutDelay)
            .set_stats_interval(None)
            .set_crypto_provider(Arc::new(crypto::software_provider()))
            .build(now);
        rtc.add_local_candidate(Candidate::host(local, "udp").map_err(error)?);
        let answer = rtc.sdp_api().accept_offer(offer).map_err(error)?;
        let answer = answer.to_sdp_string();
        if !answer.contains("H264/90000") {
            return Err(Error("the offer has no video in H.264".into()));
        }
        let mut viewer = Viewer {
            rtc,
            local,
            video: None,
            created: now,
            connected: false,
            gone: false,
            need_complete: true,
            asked: false,
            next: now,
            queue: VecDeque::new(),
            dropped: 0,
        };
        viewer.drain(now);
        Ok((viewer, answer))
    }

    /// Whether a packet from the network is meant for this viewer.
    pub fn accepts(&self, from: SocketAddr, data: &[u8], now: Instant) -> bool {
        Receive::new(Protocol::Udp, from, self.local, data)
            .is_ok_and(|r| self.rtc.accepts(&Input::Receive(now, r)))
    }

    /// Handles a packet for which [`Viewer::accepts`] was true.
    pub fn receive(&mut self, from: SocketAddr, data: &[u8], now: Instant) {
        if let Ok(r) = Receive::new(Protocol::Udp, from, self.local, data) {
            self.input(Input::Receive(now, r), now);
        }
    }

    /// When [`Viewer::wake`] must be called at the latest.
    pub fn next_wake(&self) -> Instant {
        self.next
    }

    pub fn wake(&mut self, now: Instant) {
        if !self.connected && now > self.created + CONNECT {
            self.gone = true;
        }
        self.input(Input::Timeout(now), now);
    }

    /// Sends a picture, an H.264 access unit with start codes. `time` is in microseconds.
    pub fn send(&mut self, data: &Arc<[u8]>, complete: bool, time: u64, now: Instant) {
        if !self.connected || self.gone {
            return;
        }
        if self.queue.front().is_some_and(|p| now > p.queued + QUEUE) {
            self.dropped += self.queue.len() as u64;
            self.queue.clear();
            self.need_complete = true;
        }
        if self.need_complete && !complete {
            self.asked = true;
            return;
        }
        let Some((mid, pt)) = self.video else { return };
        // The time must move on in the connection before new data comes in.
        self.input(Input::Timeout(now), now);
        let Some(writer) = self.rtc.writer(mid) else {
            return;
        };
        // Show each picture as soon as it is there.
        let writer = writer.playout_delay(MediaTime::ZERO, MediaTime::ZERO);
        let time = MediaTime::from_90khz(time.saturating_mul(9) / 100);
        self.need_complete = writer.write(pt, now, time, data.clone()).is_err();
        self.drain(now);
        // The packets are made in the next time step. Take it now, so that they do not wait for the next wake-up.
        self.input(Input::Timeout(now), now);
    }

    /// True once after the browser asked for a complete picture, or when it needs one.
    pub fn take_request(&mut self) -> bool {
        std::mem::take(&mut self.asked)
    }

    /// The packet to send next.
    pub fn packet(&self) -> Option<(&[u8], SocketAddr)> {
        self.queue.front().map(|p| (&p.data[..], p.to))
    }

    /// Call after the packet from [`Viewer::packet`] was sent.
    pub fn sent(&mut self) {
        self.queue.pop_front();
    }

    pub fn is_connected(&self) -> bool {
        self.connected && !self.gone
    }

    /// The browser is gone; drop this viewer.
    pub fn is_gone(&self) -> bool {
        self.gone || !self.rtc.is_alive()
    }

    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    fn input(&mut self, input: Input<'_>, now: Instant) {
        if self.rtc.handle_input(input).is_err() {
            self.gone = true;
        }
        self.drain(now);
    }

    fn drain(&mut self, now: Instant) {
        loop {
            match self.rtc.poll_output() {
                Ok(Output::Timeout(t)) => {
                    self.next = t;
                    return;
                }
                Ok(Output::Transmit(t)) => self.queue.push_back(Packet {
                    queued: now,
                    to: t.destination,
                    data: t.contents.into(),
                }),
                Ok(Output::Event(e)) => self.event(&e),
                Err(_) => {
                    self.gone = true;
                    self.next = now + QUEUE;
                    return;
                }
            }
        }
    }

    fn event(&mut self, event: &Event) {
        match event {
            Event::Connected => {
                self.connected = true;
                self.asked = true;
            }
            Event::IceConnectionStateChange(IceConnectionState::Disconnected) | Event::Closed => {
                self.gone = true;
            }
            Event::KeyframeRequest(_) => self.asked = true,
            Event::MediaAdded(m) if self.video.is_none() => {
                // Packetization mode 1 allows pictures larger than one packet.
                let pt = self.rtc.writer(m.mid).and_then(|w| {
                    w.payload_params()
                        .find(|p| {
                            p.spec().codec == Codec::H264
                                && p.spec().format.packetization_mode == Some(1)
                        })
                        .map(|p| p.pt())
                });
                self.video = pt.map(|pt| (m.mid, pt));
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use str0m::change::SdpAnswer;
    use str0m::media::{Direction, MediaKind};

    const SERVER: &str = "10.0.0.1:443";
    const BROWSER: &str = "10.0.0.2:5000";

    struct Browser {
        rtc: Rtc,
        got: Vec<Vec<u8>>,
        out: Vec<Vec<u8>>,
    }

    impl Browser {
        fn drain(&mut self) {
            loop {
                match self.rtc.poll_output().unwrap() {
                    Output::Timeout(_) => return,
                    Output::Transmit(t) => self.out.push(t.contents.into()),
                    Output::Event(Event::MediaData(d)) => self.got.push(d.data.to_vec()),
                    Output::Event(_) => {}
                }
            }
        }
    }

    fn connect(now: &mut Instant) -> (Viewer, Browser) {
        let mut rtc = Rtc::builder()
            .set_crypto_provider(Arc::new(crypto::software_provider()))
            .build(*now);
        rtc.add_local_candidate(Candidate::host(BROWSER.parse().unwrap(), "udp").unwrap());
        let mut change = rtc.sdp_api();
        change.add_media(MediaKind::Video, Direction::RecvOnly, None, None, None);
        let (offer, pending) = change.apply().unwrap();
        let (viewer, answer) =
            Viewer::new(&offer.to_sdp_string(), SERVER.parse().unwrap(), *now).unwrap();
        rtc.sdp_api()
            .accept_answer(pending, SdpAnswer::from_sdp_string(&answer).unwrap())
            .unwrap();
        let mut browser = Browser {
            rtc,
            got: Vec::new(),
            out: Vec::new(),
        };
        browser.drain();
        let mut viewer = viewer;
        for _ in 0..400 {
            step(&mut viewer, &mut browser, now);
            if viewer.is_connected() && browser.rtc.is_connected() {
                return (viewer, browser);
            }
        }
        panic!("did not connect");
    }

    fn step(viewer: &mut Viewer, browser: &mut Browser, now: &mut Instant) {
        *now += Duration::from_millis(5);
        while let Some((data, to)) = viewer.packet() {
            assert_eq!(to, BROWSER.parse().unwrap());
            let r = Receive::new(Protocol::Udp, SERVER.parse().unwrap(), to, data).unwrap();
            browser.rtc.handle_input(Input::Receive(*now, r)).unwrap();
            browser.drain();
            viewer.sent();
        }
        browser.rtc.handle_input(Input::Timeout(*now)).unwrap();
        browser.drain();
        for data in std::mem::take(&mut browser.out) {
            let from = BROWSER.parse().unwrap();
            assert!(viewer.accepts(from, &data, *now));
            viewer.receive(from, &data, *now);
        }
        viewer.wake(*now);
    }

    fn picture(n: u8, len: usize) -> Arc<[u8]> {
        let mut v = vec![0, 0, 0, 1, if n == 0 { 0x65 } else { 0x41 }];
        v.extend(std::iter::repeat_n(n + 1, len));
        v.into()
    }

    #[test]
    fn pictures_arrive_unchanged() {
        let mut now = Instant::now();
        let (mut viewer, mut browser) = connect(&mut now);
        assert!(
            viewer.take_request(),
            "a new viewer needs a complete picture"
        );
        // Incomplete pictures are useless before the first complete one.
        viewer.send(&picture(9, 100), false, 0, now);
        assert!(viewer.packet().is_none_or(|p| p.0.len() < 100));
        let sent: Vec<_> = (0..10).map(|n| picture(n, 5000)).collect();
        for (n, p) in sent.iter().enumerate() {
            viewer.send(p, n == 0, n as u64 * 33_333, now);
            for _ in 0..6 {
                step(&mut viewer, &mut browser, &mut now);
            }
        }
        for _ in 0..50 {
            step(&mut viewer, &mut browser, &mut now);
        }
        assert_eq!(browser.got.len(), sent.len());
        for (a, b) in browser.got.iter().zip(&sent) {
            assert_eq!(a[..], b[..]);
        }
    }

    #[test]
    fn a_stuck_queue_is_dropped_and_a_complete_picture_is_requested() {
        let mut now = Instant::now();
        let (mut viewer, _) = connect(&mut now);
        viewer.take_request();
        viewer.send(&picture(0, 5000), true, 0, now);
        let full = viewer.queue.len();
        assert!(
            full >= 5,
            "the whole picture must be ready to send, not {full} packets"
        );
        now += Duration::from_millis(600);
        viewer.send(&picture(1, 5000), false, 600_000, now);
        assert!(viewer.queue.len() < full);
        assert!(viewer.dropped() > 0);
        assert!(viewer.take_request());
    }

    #[test]
    fn hostile_offers_and_packets_do_no_harm() {
        let now = Instant::now();
        let local = SERVER.parse().unwrap();
        for offer in [
            "",
            "v=0\r\n",
            "\0\0",
            "v=0\r\no=- 1 1 IN IP4 0.0.0.0\r\ns=-\r\nt=0 0\r\n",
        ] {
            assert!(Viewer::new(offer, local, now).is_err(), "{offer:?}");
        }
        let mut now = now;
        let (mut viewer, _) = connect(&mut now);
        let from: SocketAddr = BROWSER.parse().unwrap();
        let mut x = 1u32;
        for len in (0..1500).chain(0..1500) {
            let junk: Vec<u8> = (0..len)
                .map(|_| {
                    x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    (x >> 24) as u8
                })
                .collect();
            if viewer.accepts(from, &junk, now) {
                viewer.receive(from, &junk, now);
            }
        }
        assert!(viewer.is_connected());
    }
}
