//! Watching the video, over WebRTC or directly, and what can be seen from the outside while doing so.

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use str0m::change::SdpAnswer;
use str0m::media::{Direction, MediaKind};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc};
use tokio::net::UdpSocket;
use tokio_tungstenite::tungstenite::Message;

use crate::Page;

/// The types of the parts of an H.264 picture.
pub fn parts(data: &[u8]) -> Vec<u8> {
    let starts = data
        .windows(4)
        .enumerate()
        .filter(|(_, w)| w == &[0, 0, 0, 1]);
    starts
        .filter_map(|(i, _)| data.get(i + 4))
        .map(|b| b & 0x1f)
        .collect()
}

/// The next message of this kind from the server.
pub async fn text(page: &mut Page, kind: &str) -> Value {
    // Pictures may come all the time, so a limit for each message is not enough.
    let end = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        let m = tokio::time::timeout_at(end, page.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if let Message::Text(t) = m {
            let v: Value = serde_json::from_str(&t).unwrap();
            heard(page, &v).await;
            if v["type"] == kind {
                return v;
            }
        }
    }
}

/// Like our page: whatever comes after this is meant for the input role of this message.
pub async fn heard(page: &mut Page, m: &Value) {
    if m["type"] == "control" {
        let answer = serde_json::json!({ "type": "heard", "role": m["role"] });
        // It may be closed already, and then the next message says so.
        let _ = page.send(Message::text(answer.to_string())).await;
    }
}

/// Without a picture for so long at the end, a viewer did not watch until the end.
const SILENT: Duration = Duration::from_secs(3);

/// Whether the live connection ended with this. Everything else on it does not matter to somebody who only watches.
fn end(m: Option<Result<Message, tokio_tungstenite::tungstenite::Error>>) -> Option<String> {
    match m {
        None => Some("the server closed the live connection".into()),
        Some(Err(e)) => Some(format!("the live connection broke: {e}")),
        Some(Ok(Message::Close(c))) => {
            let code = c.map_or(0, |c| c.code.into());
            Some(format!(
                "the server closed the live connection, code {code}"
            ))
        }
        Some(Ok(_)) => None,
    }
}

/// What arrived.
#[derive(Default)]
pub struct Pictures {
    /// The time since the request, for each picture.
    pub at: Vec<Duration>,
    pub sizes: Vec<usize>,
    /// When the board got each picture from its encoder, in seconds since some moment.
    pub made: Vec<f64>,
    pub complete: usize,
    /// The largest complete picture, and the largest other one, in bytes.
    pub largest: [usize; 2],
    /// All bytes of pictures that are not complete. A screen that does not change needs nearly none.
    pub changes: usize,
    /// What [`Way::keep`] asked for, as a file with H.264.
    pub sample: Vec<u8>,
    /// The parts of the first picture.
    pub first: Vec<u8>,
    /// Pictures before which others are missing.
    pub breaks: usize,
    /// Packets with video that arrived, and that did not arrive when they were first sent.
    pub packets: u64,
    pub lost: u64,
    /// How long somebody watched.
    pub watched: Duration,
    /// Why it ended before that was wanted.
    pub ended: Option<String>,
}

impl Pictures {
    fn add(&mut self, at: Duration, made: f64, data: &[u8]) {
        self.made.push(made);
        let parts = parts(data);
        let complete = parts.contains(&5);
        self.complete += usize::from(complete);
        self.changes += if complete { 0 } else { data.len() };
        let largest = &mut self.largest[usize::from(!complete)];
        *largest = data.len().max(*largest);
        if self.at.is_empty() {
            self.first = parts;
        }
        self.at.push(at);
        self.sizes.push(data.len());
    }

    /// What is wrong when the pictures did not come until the end.
    pub fn problem(&self) -> Option<String> {
        if let Some(why) = &self.ended {
            return Some(format!(
                "ended after {:.1} s: {why}",
                self.watched.as_secs_f64()
            ));
        }
        let last = self.at.last().copied().unwrap_or_default();
        let silent = self.watched.saturating_sub(last);
        (silent > SILENT).then(|| {
            let (silent, all) = (silent.as_secs_f64(), self.watched.as_secs_f64());
            format!("no picture in the last {silent:.1} of {all:.1} s")
        })
    }

    /// Times between two pictures, the shortest first.
    pub fn gaps(&self) -> Vec<Duration> {
        let mut gaps: Vec<Duration> = self.at.windows(2).map(|w| w[1] - w[0]).collect();
        gaps.sort();
        gaps
    }

    /// How much longer each picture was on its way than the fastest one, the shortest first. The clocks of the board and of this
    /// computer have nothing in common, so the time of the fastest one is unknown.
    pub fn delays(&self) -> Vec<Duration> {
        let way = |(at, made): (&Duration, &f64)| at.as_secs_f64() - made;
        let ways: Vec<f64> = self.at.iter().zip(&self.made).map(way).collect();
        let fastest = ways.iter().copied().fold(f64::INFINITY, f64::min);
        let mut delays: Vec<Duration> = ways
            .iter()
            .map(|w| Duration::from_secs_f64((w - fastest).max(0.0)))
            .collect();
        delays.sort();
        delays
    }

    /// Pictures per second, between the first and the last.
    pub fn rate(&self) -> f64 {
        match (self.at.first(), self.at.last()) {
            (Some(a), Some(b)) if b > a => (self.at.len() - 1) as f64 / (*b - *a).as_secs_f64(),
            _ => 0.0,
        }
    }
}

/// The sequence numbers of one stream. They have 16 bits, so they start again now and then.
#[derive(Default)]
struct Numbers {
    seen: HashSet<u64>,
    last: Option<u64>,
}

impl Numbers {
    fn add(&mut self, n: u16) {
        let last = self.last.unwrap_or(0x1_0000 + u64::from(n));
        let step = n.wrapping_sub(last as u16) as i16;
        let n = last.saturating_add_signed(step.into());
        self.seen.insert(n);
        self.last = Some(last.max(n));
    }

    fn lost(&self) -> u64 {
        let (Some(first), Some(last)) = (self.seen.iter().min(), self.last) else {
            return 0;
        };
        last - first + 1 - self.seen.len() as u64
    }
}

/// What is between the server and somebody who watches. It is made here, in front of the receiver, so it needs no rights on this computer.
#[derive(Debug, Clone)]
pub struct Way {
    /// Bytes per second.
    pub rate: f64,
    /// Bytes that may wait. The rest is thrown away.
    pub room: f64,
    /// Out of 1000 packets with video, so many get lost.
    pub loss: u64,
    /// The time from which on the pictures are kept, beginning with a complete one, and the time until which.
    pub keep: std::ops::Range<Duration>,
}

impl Default for Way {
    fn default() -> Self {
        Way {
            rate: f64::INFINITY,
            room: f64::INFINITY,
            loss: 0,
            keep: Duration::ZERO..Duration::ZERO,
        }
    }
}

/// Watches over WebRTC like a browser. It ends after `enough` pictures or after `limit`. Other messages that come meanwhile are lost.
pub async fn watch(page: &mut Page, enough: usize, limit: Duration) -> Pictures {
    watch_slowly(page, enough, limit, f64::INFINITY).await
}

/// The same behind a network that takes only so many bytes per second and lets everything else wait.
pub async fn watch_slowly(page: &mut Page, enough: usize, limit: Duration, rate: f64) -> Pictures {
    watch_without_room(page, enough, limit, rate, f64::INFINITY).await
}

/// The same behind a network that lets only `room` bytes wait and throws the rest away.
pub async fn watch_without_room(
    page: &mut Page,
    enough: usize,
    limit: Duration,
    rate: f64,
    room: f64,
) -> Pictures {
    let way = Way {
        rate,
        room,
        ..Way::default()
    };
    watch_through(page, enough, limit, way).await
}

/// The same with everything that can be between the two.
pub async fn watch_through(page: &mut Page, enough: usize, limit: Duration, way: Way) -> Pictures {
    let Way {
        rate,
        room,
        loss,
        keep,
    } = way;
    let mut chance = {
        use std::hash::{BuildHasher, RandomState};
        let random = RandomState::new();
        let mut n = 0u64;
        move || {
            n += 1;
            random.hash_one(n) % 1000
        }
    };
    let server = page.get_ref().get_ref().0.peer_addr().unwrap();
    let probe = std::net::UdpSocket::bind(if server.is_ipv4() {
        "0.0.0.0:0"
    } else {
        "[::]:0"
    })
    .unwrap();
    probe.connect(server).unwrap();
    let udp = UdpSocket::bind((probe.local_addr().unwrap().ip(), 0))
        .await
        .unwrap();
    // As much as Chromium wants. With less the kernel throws away a part of a large picture when the server is on the same computer.
    let _ = socket2::SockRef::from(&udp).set_recv_buffer_size(256 * 1024);
    let me = udp.local_addr().unwrap();
    let mut rtc = Rtc::builder()
        .set_crypto_provider(Arc::new(gluur_rtc::crypto::software_provider()))
        .build(Instant::now());
    rtc.add_local_candidate(Candidate::host(me, "udp").unwrap());
    let mut change = rtc.sdp_api();
    change.add_media(MediaKind::Video, Direction::RecvOnly, None, None, None);
    let (offer, pending) = change.apply().unwrap();
    let start = Instant::now();
    let offer = json!({ "type": "offer", "sdp": offer.to_sdp_string() }).to_string();
    page.send(Message::text(offer)).await.unwrap();
    let answer = text(page, "answer").await;
    let answer = SdpAnswer::from_sdp_string(answer["sdp"].as_str().unwrap()).unwrap();
    rtc.sdp_api().accept_answer(pending, answer).unwrap();

    let mut got = Pictures::default();
    let mut streams: HashMap<[u8; 4], Numbers> = HashMap::new();
    let mut buf = vec![0; 2000];
    let mut on_the_way: VecDeque<(Instant, SocketAddr, Vec<u8>)> = VecDeque::new();
    let mut free = Instant::now();
    while got.at.len() < enough && start.elapsed() < limit && got.ended.is_none() {
        let next = loop {
            match rtc.poll_output().unwrap() {
                Output::Timeout(t) => break t,
                Output::Transmit(t) => {
                    udp.send_to(&t.contents, t.destination).await.unwrap();
                }
                Output::Event(Event::MediaData(d)) => {
                    got.breaks += usize::from(!d.contiguous);
                    let now = start.elapsed();
                    let begins = !got.sample.is_empty() || parts(&d.data).contains(&5);
                    if keep.contains(&now) && begins {
                        got.sample.extend_from_slice(&d.data);
                    }
                    got.add(now, d.time.as_seconds(), &d.data);
                }
                Output::Event(Event::IceConnectionStateChange(
                    IceConnectionState::Disconnected,
                )) => {
                    got.ended = Some("WebRTC lost the server".into());
                }
                Output::Event(_) => {}
            }
        };
        let arrives = on_the_way.front().map(|p| p.0);
        if arrives.is_some_and(|t| t <= Instant::now())
            && let Some((_, from, data)) = on_the_way.pop_front()
        {
            let r = Receive::new(Protocol::Udp, from, me, &data[..]).unwrap();
            rtc.handle_input(Input::Receive(Instant::now(), r)).unwrap();
            continue;
        }
        let wait = next
            .min(arrives.unwrap_or(next))
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(50));
        let received = tokio::select! {
            r = tokio::time::timeout(wait, udp.recv_from(&mut buf)) => r,
            // Reading also answers the pings of the server. Without an answer it takes us for gone after a while.
            m = page.next() => {
                got.ended = end(m);
                continue;
            }
        };
        match received {
            Ok(r) => {
                let (n, from) = r.unwrap();
                let data = &buf[..n];
                let wait = free.saturating_duration_since(Instant::now());
                if room.is_finite() && wait.as_secs_f64() * rate > room {
                    continue;
                }
                if data[0] >> 6 == 2 && chance() < loss {
                    continue;
                }
                // Video, and not the messages about it, which use the types 64 to 95.
                if n >= 12 && data[0] >> 6 == 2 && !(64..96).contains(&(data[1] & 0x7f)) {
                    let stream = data[8..12].try_into().unwrap();
                    let number = u16::from_be_bytes([data[2], data[3]]);
                    streams.entry(stream).or_default().add(number);
                }
                free = free.max(Instant::now()) + Duration::from_secs_f64(n as f64 / rate);
                on_the_way.push_back((free, from, data.to_vec()));
            }
            Err(_) => rtc.handle_input(Input::Timeout(Instant::now())).unwrap(),
        }
    }
    got.watched = start.elapsed();
    // Packets that are sent again have a stream of their own, which is smaller.
    if let Some(video) = streams.values().max_by_key(|s| s.seen.len()) {
        (got.packets, got.lost) = (video.seen.len() as u64, video.lost());
    }
    got
}

/// Asks for the pictures without WebRTC. It ends after `enough` pictures or after `limit`.
pub async fn direct(page: &mut Page, enough: usize, limit: Duration) -> Pictures {
    direct_slowly(page, enough, limit, f64::INFINITY).await
}

/// The same, but takes only so many bytes per second.
pub async fn direct_slowly(page: &mut Page, enough: usize, limit: Duration, rate: f64) -> Pictures {
    if rate.is_finite() {
        let tcp = page.get_ref().get_ref().0;
        socket2::SockRef::from(tcp)
            .set_recv_buffer_size(16 * 1024)
            .unwrap();
    }
    let start = Instant::now();
    page.send(Message::text(r#"{"type":"direct"}"#))
        .await
        .unwrap();
    let mut got = Pictures::default();
    let mut last = 0;
    while got.at.len() < enough && start.elapsed() < limit {
        let left = limit.saturating_sub(start.elapsed());
        let Ok(m) = tokio::time::timeout(left, page.next()).await else {
            break;
        };
        let m = match m {
            Some(Ok(m)) if !m.is_close() => m,
            m => {
                got.ended = end(m);
                break;
            }
        };
        if let Message::Binary(b) = m {
            let complete = parts(&b[9..]).contains(&5);
            assert_eq!(
                b[0] == 1,
                complete,
                "the mark for complete pictures is wrong"
            );
            let time = u64::from_le_bytes(b[1..9].try_into().unwrap());
            assert!(time > last, "time must move on");
            last = time;
            tokio::time::sleep(Duration::from_secs_f64(b.len() as f64 / rate)).await;
            got.add(start.elapsed(), time as f64 / 1e6, &b[9..]);
        }
    }
    got.watched = start.elapsed();
    got
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_viewer_that_ends_early_is_noticed() {
        let seconds = Duration::from_secs;
        let mut p = Pictures {
            at: (0..45).map(seconds).collect(),
            watched: seconds(45),
            ..Pictures::default()
        };
        assert_eq!(p.problem(), None);
        p.at.truncate(35);
        assert_eq!(
            p.problem().unwrap(),
            "no picture in the last 11.0 of 45.0 s"
        );
        p.at.clear();
        assert!(p.problem().is_some());
        p.ended = Some("x".into());
        assert_eq!(p.problem().unwrap(), "ended after 45.0 s: x");
    }

    #[test]
    fn lost_packets_are_counted_once() {
        let mut n = Numbers::default();
        assert_eq!(n.lost(), 0);
        // One is late, one comes twice, 1 is missing.
        for i in [65533, 65535, 65534, 65534, 0, 2, 3] {
            n.add(i);
        }
        assert_eq!((n.seen.len(), n.lost()), (6, 1));
    }
}
