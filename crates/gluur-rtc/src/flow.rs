//! Decides which pictures a viewer can get when its network is too slow for all of them.
//!
//! The browser reports about once a second which packet was the last to arrive. From when that one and the next were sent follows how
//! late the network is, and how much it can take. As long as it keeps up, nothing is limited. Pictures build on each other, so after a
//! skipped one nothing helps but a complete one; it is sent when the network should be nearly empty again.
//!
//! Some networks have no room for all packets of a large picture at once and throw the rest away. Once packets got lost, those for this
//! viewer are spread over time.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Packets that arrive this much later than the best ones wait somewhere on the way.
const LATE: Duration = Duration::from_millis(300);
/// So much may wait on the way, in the time that the network needs for it. A complete picture may come on top.
const WAITING: Duration = Duration::from_millis(400);
/// A speed over less time than this says little.
const MOMENT: Duration = Duration::from_millis(200);
/// The network counts as empty.
const EMPTY: Duration = Duration::from_millis(50);
/// Without any report for this long, nothing arrives any more. Then a complete picture goes out this often, to try.
const SILENCE: Duration = Duration::from_secs(3);
/// Bytes per second that we always assume, because something must be sent to learn more.
const LEAST: f64 = 12_500.0;
/// Use a little less than the network can take, so that what waits there gets less.
const CAREFUL: f64 = 0.85;
/// After a good report, try this much more.
const MORE: f64 = 1.1;
/// The same near the speed at which packets got lost before.
const NEAR: f64 = 1.01;
/// A small loss there: go back a little, but expect a little more next time, because some networks always lose something.
const BACK: f64 = 0.9;
const EXPECT: f64 = 1.02;
/// The same while we look for the speed of a network that lost packets. What arrived says little then, because most of the time
/// nothing was sent.
const SEARCH: f64 = 1.5;
/// Spread packets are sent in groups for this long, so that there are not too many wake-ups.
const GROUP: Duration = Duration::from_millis(5);
/// Such a group has at least one packet.
const PACKET: f64 = 1250.0;
/// After a time in which the server did something else, what it missed goes out at once, but not more than for this long.
const CATCH_UP: Duration = Duration::from_millis(20);
/// The rest of it goes out this much faster than the limit. It is not much more than what the network takes, see `CAREFUL`.
const FASTER: f64 = 1.25;
/// Without a limit, nothing waits here for longer than this.
const HERE: Duration = Duration::from_millis(250);
/// After a loss packets are spread at this many times the bytes that all pictures need, and more and more slowly after others.
const SPREAD: f64 = 4.0;
const TIGHTER: f64 = 0.7;
/// At so many times they are not spread any more.
const NO_SPREAD: f64 = 20.0;
/// With each good report they are spread a little less. It takes minutes, because each try that goes wrong costs a picture.
const CLOSER: f64 = 1.01;
/// Packets that the browser reports on; older ones are forgotten.
const PACKETS: usize = 8192;
/// Pauses of the server that are remembered. A report is about the last second or so.
const PAUSES: usize = 32;

struct Sent {
    number: u16,
    at: Instant,
    /// All bytes that were sent up to and with this packet.
    total: f64,
    /// We threw it away, so that it cannot arrive says nothing about the network.
    thrown: bool,
}

struct Report {
    at: Instant,
    total: f64,
    lost: u64,
}

pub struct Flow {
    /// Packets that were not reported yet.
    sent: VecDeque<Sent>,
    total: f64,
    /// Bytes that were not sent yet.
    queued: f64,
    report: Option<Report>,
    /// How late packets are when nothing waits.
    best: Option<Duration>,
    /// Bytes per second that this viewer can get. `None`: there is no reason for a limit.
    rate: Option<f64>,
    /// Bytes that probably still wait on the way, at that time.
    waiting: (f64, Instant),
    /// How much may wait: less than `WAITING` if the network then loses packets.
    allowed: Duration,
    /// What the last complete picture needs on the way. It is late in any case, and what follows it too.
    complete: Duration,
    /// What it would take to send all pictures, in bytes per second.
    offered: f64,
    /// Bytes per second at which packets are spread while there is no other limit. `None`: a picture goes out at once.
    spread: Option<f64>,
    /// Bytes that may be sent now, at that time. Below zero after a group that was larger.
    credit: (f64, Instant),
    /// Bytes that should have gone out while the server had other work.
    missed: f64,
    /// What the network took when it last lost many packets that were spread.
    ceiling: Option<f64>,
    /// The speed was only found by a loss and may be much too low.
    searching: bool,
    last_offer: Option<Instant>,
    last_picture: Instant,
    /// When the server did not read reports, from and to.
    pauses: VecDeque<(Instant, Instant)>,
}

fn seconds(bytes: f64, rate: f64) -> Duration {
    Duration::from_secs_f64((bytes / rate).clamp(0.0, 3600.0))
}

impl Flow {
    pub fn new(now: Instant) -> Self {
        Flow {
            sent: VecDeque::new(),
            total: 0.0,
            queued: 0.0,
            report: None,
            best: None,
            rate: None,
            waiting: (0.0, now),
            allowed: WAITING,
            complete: Duration::ZERO,
            offered: 0.0,
            spread: None,
            credit: (0.0, now),
            missed: 0.0,
            ceiling: None,
            searching: false,
            last_offer: None,
            last_picture: now,
            pauses: VecDeque::new(),
        }
    }

    /// How long an answer took before there was any video, so when nothing waited. Reports that come first on a slow network are late
    /// already, and it could not be seen.
    pub fn round_trip(&mut self, time: Duration) {
        self.best = Some(self.best.map_or(time, |b| b.min(time)));
    }

    /// The server had other work and read nothing in this time. A report may have waited here for so long, which says nothing about the network.
    pub fn paused(&mut self, from: Instant, to: Instant) {
        if self.pauses.len() == PAUSES {
            self.pauses.pop_front();
        }
        self.pauses.push_back((from, to));
    }

    /// How much of the time since then the server read nothing.
    fn unread(&self, since: Instant) -> Duration {
        let part = |(from, to): &(Instant, Instant)| to.saturating_duration_since(since.max(*from));
        self.pauses.iter().map(part).sum()
    }

    /// Whether pictures may be skipped for this viewer.
    pub fn is_limited(&self) -> bool {
        self.rate.is_some()
    }

    /// A packet with video that will be sent.
    pub fn queue(&mut self, bytes: usize, now: Instant) {
        self.drain(now);
        if self.queued <= 0.0
            && let Some(pace) = self.pace()
        {
            // Nothing waited until now, so nothing was missed.
            self.earn(pace, Self::group(pace), now);
        }
        self.waiting.0 += bytes as f64;
        self.queued += bytes as f64;
    }

    /// A packet that will not be sent after all. Its number is as in [`Flow::packet`].
    pub fn forget(&mut self, number: Option<u16>, bytes: usize, now: Instant) {
        if let Some(number) = number {
            self.remember(number, true, now);
        }
        self.waiting.0 = (self.waiting.0 - bytes as f64).max(0.0);
        self.queued = (self.queued - bytes as f64).max(0.0);
    }

    /// The bytes per second at which packets go out, if they are spread.
    fn pace(&self) -> Option<f64> {
        let spread = self.spread?;
        Some(match self.rate {
            Some(r) if self.missed > 0.0 => r * FASTER,
            Some(r) => r,
            None => spread.max(self.queued / HERE.as_secs_f64()),
        })
    }

    fn group(pace: f64) -> f64 {
        (pace * GROUP.as_secs_f64()).max(PACKET)
    }

    fn earn(&mut self, pace: f64, group: f64, now: Instant) {
        let time = now.saturating_duration_since(self.credit.1).as_secs_f64();
        let most = group + pace * CATCH_UP.as_secs_f64();
        let credit = self.credit.0 + pace * time;
        if self.missed > 0.0 {
            self.missed -= pace * (1.0 - 1.0 / FASTER) * time;
        }
        self.missed = (self.missed + (credit - most).max(0.0)).clamp(0.0, self.queued);
        self.credit = (credit.min(most), now.max(self.credit.1));
    }

    /// Whether the next packets can go out. `None`: now, as many as there are; otherwise when, and how many bytes then.
    pub fn next_group(&mut self, now: Instant) -> Option<(Instant, usize)> {
        let pace = self.pace()?;
        let group = Self::group(pace);
        self.earn(pace, group, now);
        // A little less is fine too; otherwise rounding could give a time that is never reached.
        let missing = group - 1.0 - self.credit.0;
        if missing <= 0.0 {
            Some((now, self.credit.0 as usize))
        } else {
            let wait = seconds(missing, pace).max(Duration::from_micros(100));
            Some((now + wait, group as usize))
        }
    }

    /// Packets of a picture that was taken go out within this time.
    pub fn patience(&self) -> Duration {
        match self.spread {
            Some(_) => self.allowed + self.complete,
            None => Duration::ZERO,
        }
    }

    /// A packet with video goes out. `number` is its sequence number, or `None` if it was sent before.
    pub fn packet(&mut self, number: Option<u16>, bytes: usize, now: Instant) {
        self.queued = (self.queued - bytes as f64).max(0.0);
        if self.spread.is_some() {
            self.credit.0 -= bytes as f64;
        } else {
            // What goes out at once is no debt for later.
            self.credit = (0.0, now);
        }
        self.total += bytes as f64;
        if let Some(number) = number {
            self.remember(number, false, now);
        }
    }

    fn remember(&mut self, number: u16, thrown: bool, now: Instant) {
        if self.sent.len() == PACKETS {
            self.sent.pop_front();
        }
        self.sent.push_back(Sent {
            number,
            at: now,
            total: self.total,
            thrown,
        });
    }

    fn drain(&mut self, now: Instant) {
        let time = now.saturating_duration_since(self.waiting.1).as_secs_f64();
        // Without a limit this is not used; `limit` sets it anew.
        let gone = self.rate.unwrap_or(0.0) * time;
        // What was not sent yet cannot be gone.
        let waiting = (self.waiting.0 - gone).max(self.queued);
        self.waiting = (waiting, now.max(self.waiting.1));
    }

    fn delay(&mut self, now: Instant) -> Duration {
        self.drain(now);
        self.rate
            .map_or(Duration::ZERO, |r| seconds(self.waiting.0, r))
    }

    /// The first packet that was sent and not reported.
    fn first_sent(&self) -> Option<&Sent> {
        self.sent.iter().find(|p| !p.thrown)
    }

    fn silent(&self, now: Instant) -> bool {
        let old = |t: Instant| now.saturating_duration_since(t) > SILENCE;
        // What was sent before the report and is not in it got lost.
        self.report.as_ref().is_some_and(|r| {
            let mut after = self.sent.iter().filter(|p| !p.thrown && p.at > r.at);
            old(r.at) && after.next().is_some_and(|p| old(p.at))
        })
    }

    /// The network should have room for a complete picture.
    pub fn is_empty(&mut self, now: Instant) -> bool {
        if self.silent(now) {
            return now.saturating_duration_since(self.last_picture) > SILENCE;
        }
        self.delay(now) <= EMPTY
    }

    /// Whether to send this picture. Call it once for every picture.
    pub fn takes(&mut self, complete: bool, bytes: usize, now: Instant) -> bool {
        if let Some(last) = self.last_offer.replace(now) {
            let time = now.saturating_duration_since(last).as_secs_f64().max(0.001);
            // The average of about two seconds.
            let part = (time / 2.0).min(1.0);
            self.offered += (bytes as f64 / time - self.offered) * part;
        }
        let ok = if complete {
            self.is_empty(now)
        } else {
            !self.silent(now) && self.delay(now) <= self.allowed + self.complete
        };
        if ok {
            self.last_picture = now;
        }
        if ok && complete {
            self.complete = self
                .rate
                .map_or(Duration::ZERO, |r| seconds(bytes as f64, r));
        }
        ok
    }

    /// The bytes per second that the network took at least, when all packets up to this one have arrived now.
    ///
    /// It had to take each packet and all after it since that one was sent. The highest speed that follows from this is the real one when
    /// something waited all the time, and otherwise it is not too high. The time in which we sent nothing must not count: then the network
    /// would look slower with each picture that we skip.
    fn speed(&self, last: usize, now: Instant) -> f64 {
        let end = self.sent[last].total;
        // The packets of this report were not there yet when the last one was made.
        let (known, mut before) = self
            .report
            .as_ref()
            .map_or((None, 0.0), |r| (Some(r.at), r.total));
        let way = self.best.unwrap_or_default();
        let mut speed = 0.0_f64;
        for p in self.sent.iter().take(last + 1) {
            let since = known.map_or(p.at, |k| k.max(p.at));
            let time = now.saturating_duration_since(since).saturating_sub(way);
            speed = speed.max((end - before) / time.max(MOMENT).as_secs_f64());
            before = p.total;
        }
        speed
    }

    /// What the browser reported last: the packet with the highest number that arrived, and how many it misses since the beginning.
    /// The same report may come again.
    pub fn report(&mut self, number: u16, lost: u64, now: Instant) {
        let Some(at) = self.sent.iter().rposition(|p| p.number == number) else {
            return;
        };
        let was_silent = self.silent(now);
        let thrown = self.sent.iter().take(at).filter(|p| p.thrown).count() as u64;
        let packets = at as u64 + 1 - thrown;
        let total = self.sent[at].total;
        let speed = self.speed(at, now);
        self.sent.drain(..=at);

        // The counter has 24 bits and may even go down when packets come twice.
        let lost_before = self.report.as_ref().map_or(0, |r| r.lost);
        let newly = lost.wrapping_sub(lost_before) & 0xff_ffff;
        let newly = if newly > 0x7f_ffff {
            0
        } else {
            newly.saturating_sub(thrown).min(packets)
        };
        let part = newly as f64 / packets as f64;

        let speed = speed * (1.0 - part);
        self.report = Some(Report {
            at: now,
            total,
            lost,
        });

        if was_silent {
            // The network is back. What was true before says nothing now, so measure again.
            self.rate = None;
            self.ceiling = None;
            self.searching = false;
            self.complete = Duration::ZERO;
            return;
        }
        let (late, unread) = self.first_sent().map_or_else(Default::default, |p| {
            (now.saturating_duration_since(p.at), self.unread(p.at))
        });
        // It may be less late than this, but not more. A network that is really slow shows in the next report.
        let late = late.saturating_sub(unread);
        let best = self.best.map_or(late, |b| b.min(late));
        if self.first_sent().is_some() && unread.is_zero() {
            self.best = Some(best);
        }
        let waits = late > best + LATE + self.complete;
        let loses = packets >= 20 && part > 0.1;
        // A large picture now and then is a small part of all packets, so this begins with much less than the limit.
        let was_spread = self.spread.is_some();
        if newly >= 5 && part > 0.01 {
            let spread = self.spread.map_or(SPREAD * self.offered, |s| s * TIGHTER);
            self.spread = Some(spread.max(1.5 * self.offered).max(LEAST));
        }
        if waits {
            self.searching = false;
            self.limit(speed * CAREFUL, now);
        } else if loses {
            // The first loss came from sending everything at once and says little about the speed.
            self.searching = !was_spread;
            self.allowed /= 2;
            // Radio networks lose packets for other reasons too. Do not go to nearly nothing for that.
            let least = match part {
                0.3.. => 0.0,
                _ if was_spread => self.offered / 8.0,
                _ => self.offered / 4.0,
            };
            self.ceiling = was_spread.then_some(speed);
            self.limit((speed * CAREFUL).max(least), now);
        } else if let Some(rate) = self.rate {
            self.allowed = self.allowed.mul_f64(MORE).clamp(EMPTY, WAITING);
            let more = if self.searching { SEARCH } else { MORE };
            let mut new = (rate * more).max(speed);
            if let Some(c) = self.ceiling.filter(|c| new > c * BACK) {
                new = (rate * NEAR).max(c * BACK);
                if new > c * BACK && part > 0.01 {
                    new = c * BACK;
                    self.ceiling = Some(c * EXPECT);
                } else if new > c * 1.2 {
                    // It takes more now.
                    self.ceiling = None;
                }
            }
            self.limit(new, now);
        } else if let Some(s) = self.spread {
            let s = if newly == 0 { s * CLOSER } else { s };
            let s = s.max(1.5 * self.offered);
            self.spread = (s < NO_SPREAD * self.offered).then_some(s);
        }
        // Enough for everything, also when the screen changes more.
        if self.rate.is_some_and(|r| r > 2.0 * self.offered) {
            self.rate = None;
            self.ceiling = None;
            self.searching = false;
            self.allowed = WAITING;
            self.complete = Duration::ZERO;
        }
    }

    fn limit(&mut self, rate: f64, now: Instant) {
        let rate = rate.max(LEAST);
        self.rate = Some(rate);
        // What was not reported still waits, except for what is always on the way.
        let arrived = self.report.as_ref().map_or(0.0, |r| r.total);
        let moving = rate * self.best.unwrap_or_default().as_secs_f64();
        let on_the_way = (self.total - arrived - moving).max(0.0);
        self.waiting = (self.queued + on_the_way, now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);
    const SECOND: Duration = Duration::from_secs(1);

    /// A network that takes `rate` bytes per second and lets `room` bytes wait, and a browser at its end.
    struct Network {
        rate: f64,
        room: f64,
        way: Duration,
        /// Nothing arrives at all.
        broken: bool,
        free: Instant,
        /// When each packet arrives.
        on_the_way: VecDeque<(Instant, u16)>,
        last: Option<u16>,
        lost: u64,
    }

    /// A server that sends 30 pictures per second to one viewer.
    struct Test {
        flow: Flow,
        network: Network,
        now: Instant,
        number: u16,
        need_complete: bool,
        ticks: u32,
        small: usize,
        /// How long each picture was on its way, with the time at which it was sent.
        delays: Vec<(Instant, Duration)>,
        complete: usize,
        /// Packets that wait in the server: the picture they belong to, and whether they are its last.
        queue: VecDeque<(usize, bool)>,
        /// Pictures of which a packet got lost.
        broken: std::collections::HashSet<usize>,
    }

    impl Test {
        fn new(rate: f64, room: f64) -> Self {
            let now = Instant::now();
            let mut flow = Flow::new(now);
            flow.round_trip(40 * MS);
            Test {
                flow,
                network: Network {
                    rate,
                    room,
                    way: 20 * MS,
                    broken: false,
                    free: now,
                    on_the_way: VecDeque::new(),
                    last: None,
                    lost: 0,
                },
                now,
                // The numbers start again soon.
                number: 65_000,
                need_complete: true,
                ticks: 0,
                small: 10_000,
                delays: Vec::new(),
                complete: 0,
                queue: VecDeque::new(),
                broken: std::collections::HashSet::new(),
            }
        }

        /// Sends packets of 1000 bytes that wait, as far as they may go out.
        fn send(&mut self) {
            while let Some((picture, last)) = self.queue.front().copied() {
                if self
                    .flow
                    .next_group(self.now)
                    .is_some_and(|(t, _)| t > self.now)
                {
                    return;
                }
                self.queue.pop_front();
                self.flow.packet(Some(self.number), 1000, self.now);
                let n = &mut self.network;
                let start = n.free.max(self.now);
                if n.broken || (start - self.now).as_secs_f64() * n.rate > n.room {
                    n.lost += 1;
                    self.broken.insert(picture);
                } else {
                    n.free = start + seconds(1000.0, n.rate);
                    n.on_the_way.push_back((n.free + n.way, self.number));
                }
                self.number = self.number.wrapping_add(1);
                if last {
                    let made = self.delays[picture].0;
                    self.delays[picture].1 = n.free.max(self.now) + n.way - made;
                }
            }
        }

        /// Returns the number of pictures that were sent in this time.
        fn run(&mut self, time: Duration) -> usize {
            let before = self.delays.len();
            for _ in 0..time.as_millis() * 30 / 1000 {
                // Packets that are spread go out between the pictures.
                for _ in 0..33 {
                    self.now += SECOND / 30 / 33;
                    self.send();
                }
                self.ticks += 1;
                while let Some((at, number)) = self.network.on_the_way.front().copied() {
                    if at > self.now {
                        break;
                    }
                    self.network.last = Some(number);
                    self.network.on_the_way.pop_front();
                }
                if self.ticks % 30 == 0
                    && !self.network.broken
                    && let Some(n) = self.network.last
                {
                    self.flow.report(n, self.network.lost, self.now);
                }
                // The encoder makes a complete picture when one is wanted.
                let complete = self.need_complete && self.flow.is_empty(self.now);
                let bytes = if complete { 60_000 } else { self.small };
                let takes = self.flow.takes(complete, bytes, self.now);
                if !takes || (self.need_complete && !complete) {
                    self.need_complete = true;
                    continue;
                }
                self.need_complete = false;
                self.complete += usize::from(complete);
                let picture = self.delays.len();
                self.delays.push((self.now, Duration::ZERO));
                let packets = (bytes / 1000).max(1);
                for i in 1..=packets {
                    self.flow.queue(1000, self.now);
                    self.queue.push_back((picture, i == packets));
                }
                self.send();
            }
            self.delays.len() - before
        }

        /// How many of the last pictures arrived without a loss.
        fn whole(&self, count: usize) -> usize {
            let all = self.delays.len();
            (all - count..all)
                .filter(|p| !self.broken.contains(p))
                .count()
        }

        /// The longest delay of the last pictures.
        fn longest(&self, count: usize) -> Duration {
            self.delays
                .iter()
                .rev()
                .take(count)
                .map(|d| d.1)
                .max()
                .unwrap()
        }
    }

    #[test]
    fn a_fast_network_is_never_limited() {
        for rate in [700_000.0, 10_000_000.0] {
            let mut t = Test::new(rate, 1e9);
            for _ in 0..60 {
                assert_eq!(t.run(SECOND), 30);
                assert!(!t.flow.is_limited());
            }
            assert_eq!(t.complete, 1);
        }
    }

    #[test]
    fn a_long_way_is_not_a_slow_network() {
        let mut t = Test::new(5e6, 1e9);
        t.network.way = 600 * MS;
        t.flow = Flow::new(t.now);
        t.flow.round_trip(620 * MS);
        assert_eq!(t.run(30 * SECOND), 900);
    }

    /// Many new connections can keep the server busy for so long that reports wait in its socket.
    #[test]
    fn a_pause_of_the_server_is_not_a_slow_network() {
        for (known, way) in [(true, 20), (true, 600), (false, 20)] {
            let mut t = Test::new(5e6, 1e9);
            t.network.way = way * MS;
            t.flow = Flow::new(t.now);
            t.flow.round_trip((2 * way + 5) * MS);
            for _ in 0..20 {
                t.run(SECOND);
                // One picture goes out, and then nothing is read for a while. A report about all before it comes in meanwhile.
                let before = t.number.wrapping_sub(1);
                t.flow.queue(1000, t.now);
                t.flow.packet(Some(t.number), 1000, t.now);
                t.number = t.number.wrapping_add(1);
                let from = t.now;
                t.now += way * MS + 450 * MS;
                if known {
                    t.flow.paused(from, t.now);
                }
                t.flow.report(before, 0, t.now);
            }
            assert_eq!(t.flow.is_limited(), !known, "{way} ms");
        }
    }

    #[test]
    fn on_a_slow_network_the_delay_stays_limited() {
        // 300 kB per second are offered.
        for (rate, least) in [(200_000.0, 10), (120_000.0, 5), (60_000.0, 1)] {
            let mut t = Test::new(rate, 1e9);
            t.run(10 * SECOND);
            assert!(t.flow.is_limited());
            let got = t.run(60 * SECOND);
            let longest = t.longest(got);
            // One complete picture, what may wait, and what comes on top until a report shows that we tried too much.
            let limit = seconds(60_000.0, rate) + WAITING + LATE + 500 * MS;
            println!("{rate}: {longest:?}, {got}");
            assert!(longest < limit, "{rate}: {longest:?}, not {limit:?}");
            assert!(got >= 60 * least, "{rate}: {got} pictures");
        }
    }

    #[test]
    fn a_slow_network_with_little_room_works_too() {
        let mut t = Test::new(120_000.0, 80_000.0);
        t.run(20 * SECOND);
        assert!(t.flow.is_limited());
        let lost = t.network.lost;
        assert!(t.run(30 * SECOND) > 90);
        assert!(t.network.lost - lost < 300, "{}", t.network.lost - lost);
    }

    /// The network has room for much less than a complete picture. Without spreading not one of them ever arrives.
    #[test]
    fn large_pictures_get_through_a_network_without_room() {
        // Pictures per second that must arrive, and how much of what is sent. The first network can take a fifth of what the pictures
        // need, and this browser does not ask for lost packets again, as a real one does.
        for (rate, least, part) in [
            (60_000.0, 2, 0.8),
            (120_000.0, 4, 0.9),
            (400_000.0, 20, 0.95),
            (3_000_000.0, 28, 0.95),
        ] {
            let mut t = Test::new(rate, 15_000.0);
            t.run(30 * SECOND);
            assert!(t.flow.spread.is_some());
            let (lost, complete) = (t.network.lost, t.complete);
            let got = t.run(120 * SECOND);
            let whole = t.whole(got);
            println!(
                "{rate}: {got} pictures, {whole} whole, {} complete ones, longest {:?}, {} packets lost",
                t.complete - complete,
                t.longest(got),
                t.network.lost - lost
            );
            assert!(whole >= 120 * least, "{rate}: {whole} of {got}");
            assert!(
                whole as f64 >= got as f64 * part,
                "{rate}: {whole} of {got}"
            );
        }
    }

    #[test]
    fn a_fast_network_that_lost_something_once_is_not_slowed_down() {
        let mut t = Test::new(5e6, 1e9);
        t.run(5 * SECOND);
        t.network.lost += 200;
        t.run(30 * SECOND);
        assert!(!t.flow.is_limited());
        let got = t.run(30 * SECOND);
        assert_eq!(got, 900);
        assert!(t.longest(got) < 60 * MS, "{:?}", t.longest(got));
    }

    #[test]
    fn a_quiet_screen_is_live_on_a_slow_network() {
        let mut t = Test::new(60_000.0, 1e9);
        t.run(10 * SECOND);
        t.small = 500;
        t.run(5 * SECOND);
        assert!(t.run(10 * SECOND) >= 295);
        assert!(t.longest(290) < 100 * MS);
    }

    #[test]
    fn a_network_that_gets_better_gets_everything_again() {
        let mut t = Test::new(100_000.0, 1e9);
        t.run(10 * SECOND);
        assert!(t.flow.is_limited());
        t.network.rate = 5e6;
        t.run(30 * SECOND);
        assert!(!t.flow.is_limited());
        assert_eq!(t.run(10 * SECOND), 300);
    }

    #[test]
    fn when_nothing_arrives_little_is_sent() {
        let mut t = Test::new(5e6, 1e9);
        t.run(5 * SECOND);
        t.network.broken = true;
        t.run(4 * SECOND);
        let sent = t.run(30 * SECOND);
        assert!((5..=12).contains(&sent), "{sent}");
        t.network.broken = false;
        t.run(40 * SECOND);
        assert_eq!(t.run(5 * SECOND), 150);
    }

    #[test]
    fn strange_reports_do_no_harm() {
        let mut t = Test::new(5e6, 1e9);
        t.run(2 * SECOND);
        for (number, lost) in [
            (1, 0),
            (40_000, u64::MAX),
            (t.number.wrapping_sub(1), 1 << 40),
        ] {
            t.flow.report(number, lost, t.now);
        }
        t.run(60 * SECOND);
        assert_eq!(t.run(5 * SECOND), 150);
    }
}
