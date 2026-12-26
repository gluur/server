//! A whole connection over a poor network, with a clock of its own: the real sender, a real receiver, and what is between them.

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use str0m::change::SdpAnswer;
use str0m::media::{Direction, MediaKind};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, Input, Output, Rtc};

use crate::{Viewer, crypto};

const MS: Duration = Duration::from_millis(1);
const SERVER: &str = "10.0.0.1:443";
const BROWSER: &str = "10.0.0.2:5000";

#[derive(Clone, Copy, Debug)]
struct Network {
    /// Bytes per second.
    rate: f64,
    /// Bytes that may wait. The rest is thrown away.
    room: f64,
    /// Out of 1000 packets, so many get lost for no reason.
    loss: u32,
    /// The time for one direction.
    way: Duration,
    /// One time in each second the server does nothing for so long, because it has other work.
    busy: Duration,
}

/// What the encoder makes, in pictures and bytes.
#[derive(Clone, Copy, Debug)]
struct Stream {
    fps: u32,
    /// Pictures from one complete picture to the next. 0: only when somebody asks.
    group: u32,
    complete: usize,
    /// The smallest and the largest other picture.
    other: (usize, usize),
}

const NORMAL: Stream = Stream {
    fps: 30,
    group: 0,
    complete: 60_000,
    other: (8000, 12_000),
};

#[derive(Default, Debug)]
struct Seen {
    pictures: usize,
    breaks: usize,
    lost: usize,
    /// How late the latest picture was.
    late: Duration,
    /// The longest time without a new picture.
    gap: Duration,
}

impl Seen {
    fn check(&self, what: &str, pictures: usize, longest: u64) {
        println!("{what}: {self:?}");
        let longest = Duration::from_millis(longest);
        let ok = self.pictures >= pictures && self.gap <= longest && self.late <= longest;
        assert!(ok, "{what}: {self:?}");
    }
}

struct Random(u64);

impl Random {
    fn below(&mut self, n: u32) -> u32 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as u32 % n
    }
}

/// Watches for so many seconds. The first `skip` of them do not count.
fn watch(net: impl Fn(u32) -> Network, seed: u64, skip: u32, seconds: u32) -> Seen {
    watch_stream(net, NORMAL, seed, skip, seconds)
}

fn watch_stream(
    net: impl Fn(u32) -> Network,
    stream: Stream,
    seed: u64,
    skip: u32,
    seconds: u32,
) -> Seen {
    let (server, me): (SocketAddr, SocketAddr) =
        (SERVER.parse().unwrap(), BROWSER.parse().unwrap());
    let start = Instant::now();
    let mut now = start;
    let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let mut rtc = Rtc::builder()
        .set_crypto_provider(Arc::new(crypto::software_provider()))
        .build(now);
    rtc.add_local_candidate(Candidate::host(me, "udp").unwrap());
    let mut change = rtc.sdp_api();
    change.add_media(MediaKind::Video, Direction::RecvOnly, None, None, None);
    let (offer, pending) = change.apply().unwrap();
    let (mut viewer, answer) = Viewer::new(&offer.to_sdp_string(), server, None, now).unwrap();
    let answer = SdpAnswer::from_sdp_string(&answer).unwrap();
    rtc.sdp_api().accept_answer(pending, answer).unwrap();

    let mut down: VecDeque<(Instant, Vec<u8>)> = VecDeque::new();
    let mut up: VecDeque<(Instant, Vec<u8>)> = VecDeque::new();
    let mut free = now;
    let mut wanted = false;
    let mut connected: Option<Instant> = None;
    let mut last_seen = now;
    let mut busy_until = now;
    let mut seen = Seen::default();
    let mut ms = 0u32;
    let mut since = 0;
    let mut next = now;
    loop {
        now += MS;
        ms += 1;
        let at = connected.map_or(0, |c| (now - c).as_secs() as u32);
        if at >= skip + seconds {
            break;
        }
        let counts = connected.is_some() && at >= skip;
        let n = net(at);
        if connected.is_some() && ms % 1000 == 0 {
            busy_until = now + n.busy;
        }
        if now >= busy_until {
            while up.front().is_some_and(|p| p.0 <= now) {
                let (_, data) = up.pop_front().unwrap();
                if viewer.accepts(me, &data, now) {
                    viewer.receive(me, &data, now);
                }
            }
            if viewer.next_wake() <= now {
                viewer.wake(now);
            }
            if connected.is_none() && viewer.is_connected() && rtc.is_connected() {
                connected = Some(now);
                (next, last_seen) = (now, now);
            }
            if connected.is_some() && now >= next {
                next += Duration::from_secs(1) / stream.fps;
                since += 1;
                wanted |= viewer.take_request() || since == stream.group;
                if wanted {
                    since = 0;
                }
                let mut data = vec![0, 0, 0, 1, if wanted { 0x65 } else { 0x41 }];
                data.resize(
                    if wanted {
                        stream.complete
                    } else {
                        let (least, most) = stream.other;
                        least + random.below((most - least) as u32) as usize
                    },
                    7,
                );
                let time = (now - start).as_micros() as u64;
                viewer.send(&data.into(), wanted, time, now);
                wanted = viewer.take_request();
            }
            loop {
                let (packets, _) = viewer.packets(16, now);
                let count = packets.len();
                if count == 0 {
                    break;
                }
                for p in packets {
                    let wait = free.saturating_duration_since(now).as_secs_f64();
                    let video = p[0] >> 6 == 2;
                    if video && (wait * n.rate > n.room || random.below(1000) < n.loss) {
                        seen.lost += usize::from(counts);
                        continue;
                    }
                    free = free.max(now) + Duration::from_secs_f64(p.len() as f64 / n.rate);
                    down.push_back((free + n.way, p.to_vec()));
                }
                viewer.sent(count, now);
            }
        }
        while down.front().is_some_and(|p| p.0 <= now) {
            let (_, data) = down.pop_front().unwrap();
            let r = Receive::new(Protocol::Udp, server, me, &data).unwrap();
            rtc.handle_input(Input::Receive(now, r)).unwrap();
            read(
                &mut rtc,
                now,
                start,
                &mut up,
                n.way,
                counts.then_some(&mut seen),
                &mut last_seen,
            );
        }
        rtc.handle_input(Input::Timeout(now)).unwrap();
        read(
            &mut rtc,
            now,
            start,
            &mut up,
            n.way,
            counts.then_some(&mut seen),
            &mut last_seen,
        );
        if counts {
            seen.gap = seen.gap.max(now - last_seen);
        }
    }
    seen
}

fn read(
    rtc: &mut Rtc,
    now: Instant,
    start: Instant,
    up: &mut VecDeque<(Instant, Vec<u8>)>,
    way: Duration,
    mut seen: Option<&mut Seen>,
    last: &mut Instant,
) {
    loop {
        match rtc.poll_output().unwrap() {
            Output::Timeout(_) => return,
            Output::Transmit(t) => up.push_back((now + way, t.contents.into())),
            Output::Event(Event::MediaData(d)) => {
                *last = now;
                if let Some(s) = &mut seen {
                    s.pictures += 1;
                    s.breaks += usize::from(!d.contiguous);
                    let made = Duration::from_secs_f64(d.time.as_seconds());
                    s.late = s.late.max((now - start).saturating_sub(made));
                }
            }
            Output::Event(_) => {}
        }
    }
}

const GOOD: Network = Network {
    rate: 3e6,
    room: 1e6,
    loss: 0,
    way: MS,
    busy: Duration::ZERO,
};

/// The network was good for a minute, and then it takes only two thirds of what the pictures need.
#[test]
fn a_network_that_gets_slow_later_does_not_stop_the_pictures() {
    let slow = |at| {
        if at < 60 {
            GOOD
        } else {
            Network {
                rate: 2e5,
                room: 1e5,
                ..GOOD
            }
        }
    };
    let s = watch(slow, 1, 60, 20);
    s.check("slow later", 150, 2500);
}

/// Networks like slow Wi-Fi, with a server that has other work too. The pictures need 300 kB per second.
#[test]
fn a_poor_network_shows_something_all_the_time() {
    // Rate and room in kB, losses, ms for the way and in which the server is busy; then how many of 900 pictures must come, and the
    // longest time in ms without one, and that one may be late.
    let networks = [
        (200, 100, 0, 15, 0, 220, 2500),
        (200, 100, 0, 1, 200, 140, 3000),
        (200, 100, 20, 1, 0, 130, 3000),
        (200, 20, 0, 1, 60, 280, 2000),
        (200, 20, 20, 1, 200, 140, 2500),
        (600, 20, 50, 1, 200, 850, 900),
        (600, 1000, 50, 15, 0, 880, 900),
        (3000, 50, 20, 15, 60, 890, 900),
    ];
    std::thread::scope(|s| {
        for (rate, room, loss, way, busy, pictures, longest) in networks {
            s.spawn(move || {
                let n = Network {
                    rate: f64::from(rate) * 1e3,
                    room: f64::from(room) * 1e3,
                    loss,
                    way: MS * way,
                    busy: MS * busy,
                };
                for seed in 1..=2 {
                    watch(|_| n, seed, 0, 30).check(&format!("{n:?} #{seed}"), pictures, longest);
                }
            });
        }
    });
}

/// The slow choice of the quality on a screen full of text that moves, as measured on a real one.
#[test]
fn the_slow_choice_gets_through_slow_networks() {
    let stream = Stream {
        fps: 10,
        group: 120,
        complete: 172_000,
        other: (3900, 5800),
    };
    // Rate and room in kB, and losses.
    let networks = [(120, 100, 0), (75, 100, 0), (75, 20, 20), (60, 100, 0)];
    std::thread::scope(|s| {
        for (rate, room, loss) in networks {
            s.spawn(move || {
                let n = Network {
                    rate: f64::from(rate) * 1e3,
                    room: f64::from(room) * 1e3,
                    loss,
                    way: MS * 13,
                    busy: Duration::ZERO,
                };
                for seed in 1..=2 {
                    let s = watch_stream(|_| n, stream, seed, 0, 60);
                    s.check(&format!("slow choice, {n:?} #{seed}"), 370, 6000);
                }
            });
        }
    });
}

/// After a time without packets the server took old lost ones for a sign that the network was dead. It forgot the speed, sent a complete
/// picture much too fast and lost it, again and again: then there was no picture for a minute.
#[test]
fn a_quiet_time_is_not_taken_for_a_dead_network() {
    let stream = Stream {
        fps: 10,
        group: 120,
        complete: 172_000,
        other: (7000, 10_000),
    };
    let n = Network {
        rate: 75e3,
        room: 1e5,
        loss: 0,
        way: MS * 5,
        busy: Duration::ZERO,
    };
    std::thread::scope(|s| {
        for seed in [100, 103, 200] {
            s.spawn(move || {
                let s = watch_stream(|_| n, stream, seed, 5, 60);
                s.check(&format!("quiet #{seed}"), 25, 15_000);
            });
        }
    });
}
