//! One browser that watches over WebRTC.

use std::collections::VecDeque;
use std::fmt;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::crypto::{self, Open};
use crate::flow::Flow;
use gluur_core::board::{OpenPacketCrypto, PACKETS, PacketCrypto, PacketKeys, PlainPacket};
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
/// How often to look for a new report of the browser, which sends about one per second.
const REPORTS: Duration = Duration::from_millis(100);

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
    /// It is not protected yet, and this is needed for that.
    open: Option<Open>,
    /// It has video, with this sequence number if it is sent for the first time.
    #[allow(clippy::option_option)]
    video: Option<Option<u16>>,
}

impl Packet {
    fn plain<'a>(data: &'a mut [u8], o: &Open) -> PlainPacket<'a> {
        PlainPacket {
            data,
            header: o.header,
            rollover: o.rollover,
            counter: o.counter,
        }
    }
}

/// What protects the packets.
enum Protection {
    /// To be tried with the first packet, because only that brings the keys.
    New(Option<OpenPacketCrypto>),
    Chip(PacketKeys, Box<dyn PacketCrypto>),
    Software,
}

/// How many packets were protected, and by what.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Protected {
    pub chip: u64,
    pub software: u64,
}

/// The messages that agree on the keys. RFC 7983, 7.
fn is_dtls(data: &[u8]) -> bool {
    matches!(data.first(), Some(20..=63))
}

/// One WebRTC connection that sends the screen.
pub struct Viewer {
    rtc: Rtc,
    local: SocketAddr,
    video: Option<(Mid, Pt)>,
    created: Instant,
    /// A packet of the browser arrived.
    heard: bool,
    connected: bool,
    gone: bool,
    /// Skip pictures until a complete one, because an earlier one was lost.
    need_complete: bool,
    /// The browser asked for a complete picture.
    asked: bool,
    next: Instant,
    /// When the next packets with video may go out, if they have to wait.
    next_group: Option<Instant>,
    queue: VecDeque<Packet>,
    /// Packets that were thrown away because they waited too long.
    dropped: u64,
    flow: Flow,
    /// When the first message to agree on keys went out, until its answer comes.
    first_message: Option<Instant>,
    round_trip: Option<Duration>,
    /// Pictures that were not sent because the network is too slow.
    skipped: u64,
    protection: Protection,
    protected: Protected,
}

impl Viewer {
    /// Answers the offer of a browser. `local` is the address at which the browser can reach our UDP socket.
    /// `chip` protects the packets if it can be used.
    pub fn new(
        offer: &str,
        local: SocketAddr,
        chip: Option<OpenPacketCrypto>,
        now: Instant,
    ) -> Result<(Viewer, String), Error> {
        let offer = SdpOffer::from_sdp_string(offer).map_err(error)?;
        // "Lite" means that we only answer connection checks. The browser starts them, and we never send packets to
        // addresses that an offer happens to name.
        let mut rtc = Rtc::builder()
            .set_ice_lite(true)
            .clear_codecs()
            .enable_h264(true)
            .set_extension(5, Extension::PlayoutDelay)
            .set_stats_interval(Some(REPORTS))
            .set_crypto_provider(Arc::new(crypto::deferred_provider()))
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
            heard: false,
            connected: false,
            gone: false,
            need_complete: true,
            asked: false,
            next: now,
            next_group: None,
            queue: VecDeque::new(),
            dropped: 0,
            flow: Flow::new(now),
            first_message: None,
            round_trip: None,
            skipped: 0,
            protection: Protection::New(chip),
            protected: Protected::default(),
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
        self.heard = true;
        if let (Some(t), None, true) = (self.first_message, self.round_trip, is_dtls(data)) {
            let time = now.saturating_duration_since(t);
            self.round_trip = Some(time);
            self.flow.round_trip(time);
        }
        if let Ok(r) = Receive::new(Protocol::Udp, from, self.local, data) {
            self.input(Input::Receive(now, r), now);
        }
    }

    /// The server had other work and read no packets in this time.
    pub fn paused(&mut self, from: Instant, to: Instant) {
        self.flow.paused(from, to);
    }

    /// When [`Viewer::wake`] must be called at the latest.
    pub fn next_wake(&self) -> Instant {
        self.next.min(self.next_group.unwrap_or(self.next))
    }

    pub fn wake(&mut self, now: Instant) {
        if !self.connected && now > self.created + CONNECT {
            self.gone = true;
        }
        if now >= self.next {
            self.input(Input::Timeout(now), now);
        }
    }

    /// Sends a picture, an H.264 access unit with start codes. `time` is in microseconds.
    pub fn send(&mut self, data: &Arc<[u8]>, complete: bool, time: u64, now: Instant) {
        if !self.connected || self.gone {
            return;
        }
        let most = QUEUE + self.flow.patience();
        if self.queue.front().is_some_and(|p| now > p.queued + most) {
            self.dropped += self.queue.len() as u64;
            for p in self.queue.drain(..) {
                if let Some(number) = p.video {
                    self.flow.forget(number, p.data.len(), now);
                }
            }
            self.need_complete = true;
        }
        let takes = self.flow.takes(complete, data.len(), now);
        if !takes || (self.need_complete && !complete) {
            self.need_complete = true;
            self.skipped += u64::from(self.flow.is_limited());
            // A complete picture is larger, so ask for it only when there is room.
            self.asked = self.flow.is_empty(now);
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

    /// The next packets, at most `most`. They go to the same address and have the same size, only the last one may be shorter, so that
    /// the kernel can take them all at once. Empty if there is nothing to send.
    pub fn packets(&mut self, most: usize, now: Instant) -> (Vec<&[u8]>, SocketAddr) {
        self.next_group = None;
        let mut room = usize::MAX;
        if self.queue.front().is_some_and(|p| p.video.is_some())
            && let Some((at, bytes)) = self.flow.next_group(now)
        {
            if at > now {
                self.next_group = Some(at);
                return (Vec::new(), self.local);
            }
            room = bytes;
        }
        while self.queue.front().is_some_and(|p| p.open.is_some()) {
            self.protect(now);
        }
        let Some(first) = self.queue.front() else {
            return (Vec::new(), self.local);
        };
        let (to, size) = (first.to, first.data.len());
        let mut run: Vec<&[u8]> = Vec::new();
        for p in self.queue.iter().take(most) {
            let shorter = run.last().is_some_and(|l| l.len() < size);
            if p.open.is_some() || p.to != to || p.data.len() > size || shorter {
                break;
            }
            if !run.is_empty() && p.data.len() > room {
                break;
            }
            room = room.saturating_sub(p.data.len());
            run.push(&p.data);
        }
        (run, to)
    }

    /// Call after this many packets from [`Viewer::packets`] were sent.
    pub fn sent(&mut self, count: usize, now: Instant) {
        for p in self.queue.drain(..count.min(self.queue.len())) {
            if let Some(number) = p.video {
                self.flow.packet(number, p.data.len(), now);
            }
        }
    }

    pub fn protected(&self) -> Protected {
        self.protected
    }

    /// Protects or removes at least the first packet, which must be open.
    fn protect(&mut self, now: Instant) {
        let Some(first) = self.queue.front().and_then(|p| p.open.as_ref()) else {
            return;
        };
        if let Protection::New(chip) = self.protection {
            self.protection = match chip.and_then(|open| open(&first.keys)) {
                Some(c) => Protection::Chip(first.keys.clone(), c),
                None => Protection::Software,
            };
        }
        let mut batch = Vec::new();
        if let Protection::Chip(keys, chip) = &mut self.protection {
            for p in self.queue.iter_mut().take(PACKETS) {
                match &p.open {
                    Some(o) if o.keys == *keys && chip.takes(o.header, o.length) => {
                        batch.push(Packet::plain(&mut p.data, o));
                    }
                    _ => break,
                }
            }
            let count = batch.len();
            if count > 0 {
                let done = chip.protect(&mut batch).min(count);
                for p in self.queue.iter_mut().take(done) {
                    p.open = None;
                }
                self.protected.chip += done as u64;
                if done < count {
                    // Nobody knows what is in the others now. To protect them again could even undo the encryption, so they are lost.
                    // The browser asks for them, and then they are made again.
                    for p in self.queue.drain(done..count) {
                        if let Some(number) = p.video {
                            self.flow.forget(number, p.data.len(), now);
                        }
                    }
                    self.protection = Protection::Software;
                }
                return;
            }
        }
        for p in self.queue.iter_mut().take(PACKETS) {
            if let Some(o) = p.open.take() {
                crypto::protect(&o.keys, &mut Packet::plain(&mut p.data, &o));
                self.protected.software += 1;
            }
        }
    }

    pub fn was_heard(&self) -> bool {
        self.heard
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

    pub fn skipped(&self) -> u64 {
        self.skipped
    }

    /// Whether the network of this viewer is too slow for all pictures.
    pub fn is_slow(&self) -> bool {
        self.flow.is_limited()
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
                Ok(Output::Transmit(t)) => {
                    let data: Vec<u8> = t.contents.into();
                    let Ok(open) = crypto::take_open(data.len()) else {
                        self.gone = true;
                        self.queue.clear();
                        self.next = now + QUEUE;
                        return;
                    };
                    if is_dtls(&data) {
                        self.first_message.get_or_insert(now);
                    }
                    let video = self.video_number(&data);
                    let mut place = self.queue.len();
                    if video.is_some() {
                        self.flow.queue(data.len(), now);
                    } else if let Some(first) = self.queue.iter().position(|p| p.video.is_some()) {
                        // Messages about the connection do not wait for video that is spread over time.
                        place = first;
                    }
                    let packet = Packet {
                        queued: now,
                        to: t.destination,
                        data,
                        open,
                        video,
                    };
                    self.queue.insert(place, packet);
                }
                Ok(Output::Event(e)) => self.event(&e, now),
                Err(_) => {
                    self.gone = true;
                    self.next = now + QUEUE;
                    return;
                }
            }
        }
    }

    /// Whether this is a packet with video, and its number if it is sent for the first time. The header is readable in any case.
    #[allow(clippy::option_option)]
    fn video_number(&self, data: &[u8]) -> Option<Option<u16>> {
        let (_, pt) = self.video?;
        let [first, kind, a, b, ..] = *data else {
            return None;
        };
        // The types 64 to 95 are messages about the video.
        if first >> 6 != 2 || (64..96).contains(&(kind & 0x7f)) {
            return None;
        }
        Some((kind & 0x7f == *pt).then(|| u16::from_be_bytes([a, b])))
    }

    fn event(&mut self, event: &Event, now: Instant) {
        match event {
            Event::Connected => {
                self.connected = true;
                self.asked = true;
            }
            Event::IceConnectionStateChange(IceConnectionState::Disconnected) | Event::Closed => {
                self.gone = true;
            }
            // On a slow network the browser gets one anyway when there is room.
            Event::KeyframeRequest(_) => self.asked |= !self.need_complete,
            Event::MediaEgressStats(s) => {
                if let Some(r) = &s.remote {
                    let number = *r.maximum_sequence_number as u16;
                    self.flow.report(number, r.packets_lost, now);
                }
            }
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
        /// The most packets that came at once.
        largest: usize,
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
        connect_with(None, now)
    }

    fn connect_with(chip: Option<OpenPacketCrypto>, now: &mut Instant) -> (Viewer, Browser) {
        let mut rtc = Rtc::builder()
            .set_crypto_provider(Arc::new(crypto::software_provider()))
            .build(*now);
        rtc.add_local_candidate(Candidate::host(BROWSER.parse().unwrap(), "udp").unwrap());
        let mut change = rtc.sdp_api();
        change.add_media(MediaKind::Video, Direction::RecvOnly, None, None, None);
        let (offer, pending) = change.apply().unwrap();
        let (viewer, answer) =
            Viewer::new(&offer.to_sdp_string(), SERVER.parse().unwrap(), chip, *now).unwrap();
        rtc.sdp_api()
            .accept_answer(pending, SdpAnswer::from_sdp_string(&answer).unwrap())
            .unwrap();
        let mut browser = Browser {
            rtc,
            got: Vec::new(),
            out: Vec::new(),
            largest: 0,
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
        loop {
            let (packets, to) = viewer.packets(16, *now);
            let (count, size) = (packets.len(), packets.first().map_or(0, |p| p.len()));
            if count == 0 {
                break;
            }
            assert_eq!(to, BROWSER.parse().unwrap());
            for (i, data) in packets.into_iter().enumerate() {
                assert!(data.len() == size || (i == count - 1 && data.len() < size));
                let r = Receive::new(Protocol::Udp, SERVER.parse().unwrap(), to, data).unwrap();
                browser.rtc.handle_input(Input::Receive(*now, r)).unwrap();
                browser.drain();
            }
            browser.largest = browser.largest.max(count);
            viewer.sent(count, *now);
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

    /// A chip made of software. It fails after a number of packets, and spoils the packet at which that happens.
    struct Chip(PacketKeys, usize);

    impl PacketCrypto for Chip {
        fn takes(&self, header: usize, length: usize) -> bool {
            header.is_multiple_of(4) && length <= 1500
        }
        fn protect(&mut self, packets: &mut [PlainPacket<'_>]) -> usize {
            assert!((1..=PACKETS).contains(&packets.len()));
            for (i, p) in packets.iter_mut().enumerate() {
                crypto::protect(&self.0, p);
                if self.1 == 0 {
                    return i;
                }
                self.1 -= 1;
            }
            packets.len()
        }
    }

    #[test]
    fn pictures_arrive_unchanged_in_software() {
        let p = pictures_arrive(None);
        assert!(p.chip == 0 && p.software > 40, "{p:?}");
        assert_eq!(
            pictures_arrive(Some(|_| None)),
            p,
            "a chip that is not there"
        );
    }

    #[test]
    fn pictures_arrive_unchanged_with_a_chip() {
        let p = pictures_arrive(Some(|k| Some(Box::new(Chip(k.clone(), usize::MAX)))));
        assert!(p.software == 0 && p.chip > 40, "{p:?}");
    }

    #[test]
    fn pictures_arrive_unchanged_when_the_chip_fails() {
        let p = pictures_arrive(Some(|k| Some(Box::new(Chip(k.clone(), 13)))));
        assert!(p.chip == 13 && p.software > 20, "{p:?}");
    }

    fn pictures_arrive(chip: Option<OpenPacketCrypto>) -> Protected {
        let mut now = Instant::now();
        let (mut viewer, mut browser) = connect_with(chip, &mut now);
        assert!(
            viewer.take_request(),
            "a new viewer needs a complete picture"
        );
        // Incomplete pictures are useless before the first complete one.
        viewer.send(&picture(9, 100), false, 0, now);
        assert!(
            viewer
                .packets(1, now)
                .0
                .first()
                .is_none_or(|p| p.len() < 100)
        );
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
        assert!(browser.largest >= 4, "packets of a picture go together");
        viewer.protected()
    }

    /// Some encoders make several parts, one with each thread.
    #[test]
    fn a_picture_in_several_parts_stays_one_picture() {
        let mut now = Instant::now();
        let (mut viewer, mut browser) = connect(&mut now);
        let part = |kind: u8, len: usize| {
            let mut v = vec![0, 0, 0, 1, kind];
            v.extend(std::iter::repeat_n(kind, len));
            v
        };
        let complete: Vec<u8> = [
            part(0x67, 12),
            part(0x68, 4),
            part(0x65, 4000),
            part(0x65, 20),
            part(0x65, 1300),
        ]
        .concat();
        let mut sent: Vec<Arc<[u8]>> = vec![complete.into()];
        for sizes in [[3000, 9, 9], [9, 9, 9], [9, 9, 3000]] {
            sent.push(sizes.map(|n| part(0x61, n)).concat().into());
        }
        for (n, p) in sent.iter().enumerate() {
            viewer.send(p, n == 0, n as u64 * 33_333, now);
            for _ in 0..6 {
                step(&mut viewer, &mut browser, &mut now);
            }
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

    /// What waits must be split up and still arrive in order and whole.
    #[test]
    fn a_picture_that_is_spread_arrives_unchanged() {
        let mut now = Instant::now();
        let (mut viewer, mut browser) = connect(&mut now);
        viewer.send(&picture(0, 5000), true, 0, now);
        for _ in 0..300 {
            step(&mut viewer, &mut browser, &mut now);
        }
        // Half of everything got lost, says the browser.
        for n in 0..40 {
            viewer.flow.queue(1000, now);
            viewer.flow.packet(Some(n), 1000, now);
        }
        viewer.flow.report(39, 20, now);
        let large = picture(1, 60_000);
        while !viewer.flow.is_empty(now) {
            step(&mut viewer, &mut browser, &mut now);
        }
        browser.largest = 0;
        let before = browser.got.len();
        viewer.send(&large, true, 1_000_000, now);
        let start = now;
        while browser.got.len() == before {
            step(&mut viewer, &mut browser, &mut now);
            assert!(now < start + Duration::from_secs(10), "it did not arrive");
        }
        assert_eq!(browser.got[before][..], large[..]);
        assert!(
            now > start + Duration::from_millis(100),
            "it was not spread"
        );
        assert!(browser.largest < 16, "{}", browser.largest);
        assert_eq!(viewer.dropped(), 0);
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
            assert!(Viewer::new(offer, local, None, now).is_err(), "{offer:?}");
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
