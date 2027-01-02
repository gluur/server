//! Sends reports without ever waiting for the computer.

use std::collections::VecDeque;
use std::io;
use std::time::{Duration, Instant};

use gluur_core::board::InputSink;
use gluur_core::input::ToInput;
use gluur_core::power::{Locks, Usb};

use crate::reports::Report;

/// One `/dev/hidg*`.
pub trait Node {
    /// Must not wait: `WouldBlock` if the computer did not fetch the last report yet.
    fn write(&mut self, report: &[u8]) -> io::Result<()>;

    /// Takes what the computer sent, so that it does not wait for us, and gives the last of it: the lights of the keyboard.
    fn lights(&mut self) -> Option<u8>;
}

/// Says what the computer does with the USB device.
pub trait Bus {
    fn state(&mut self) -> Usb;
}

#[derive(Debug, Clone, Copy)]
pub struct Tuning {
    /// From one keyboard report to the next, so that the computer loses nothing of a pasted text.
    pub key_pace: Duration,
}

/// The kernel says "not now" also when the computer sleeps, so do not ask as fast as possible.
const AGAIN: Duration = Duration::from_millis(1);
/// What cannot be sent for so long is thrown away, and everything is released first when it works again.
const STALE: Duration = Duration::from_millis(50);
/// So many reports are a text and not somebody at the keys. To lose the rest of it for a short pause is worse than to send it late.
const TEXT: usize = 8;
const STALE_TEXT: Duration = Duration::from_secs(1);
/// The computer takes nothing for so long: then it does not read the keyboard, and somebody at the keys should know.
const SILENT: Duration = Duration::from_millis(300);
/// How often to try that.
const RELEASE_AGAIN: Duration = Duration::from_millis(100);
/// How old may our knowledge of the bus be?
const LOOK: Duration = Duration::from_millis(100);
/// Each try to wake the computer makes lines in the kernel log.
const WAKE_AGAIN: Duration = Duration::from_secs(1);
/// Reports of the keyboard that can wait: a pasted text of some thousand letters.
const WAITING: usize = 16 * 1024;
/// After such a pause it is no longer the same text.
const QUIET: Duration = Duration::from_millis(500);

struct Line<N> {
    node: N,
    queue: VecDeque<Report>,
    /// Everything must be released before anything else is sent.
    release: bool,
    /// The state that the computer knows.
    sent: Report,
    /// Since when the first one cannot be sent.
    stuck: Option<Instant>,
    /// Something was thrown away because the computer takes nothing, and that is still so.
    silent: bool,
    /// Not before this.
    due: Instant,
    pace: Duration,
    /// When something came that did not fit any more.
    full: Option<Instant>,
}

impl<N: Node> Line<N> {
    fn new(node: N, start: Report, pace: Duration, now: Instant) -> Self {
        Line {
            node,
            queue: VecDeque::new(),
            // Whoever used it before us may have left something down.
            release: true,
            sent: start,
            stuck: None,
            silent: false,
            due: now,
            pace,
            full: None,
        }
    }

    /// What the computer will know when everything is sent.
    fn last(&self) -> Report {
        self.queue.back().copied().unwrap_or(if self.release {
            self.sent.released()
        } else {
            self.sent
        })
    }

    fn add(&mut self, r: Report, now: Instant) {
        // The rest of a text that did not fit must not be typed either: with a hole in it, it could mean anything.
        if self.full.is_some_and(|t| now < t + QUIET) {
            self.full = Some(now);
            return;
        }
        self.full = None;
        // Pages repeat what is held down.
        if self.last().still() == r {
            return;
        }
        if self.queue.back_mut().is_some_and(|last| last.join(&r)) {
            return;
        }
        if self.queue.len() >= WAITING {
            gluur_core::log!("input: too much text at once; the rest is lost");
            self.full = Some(now);
            return self.forget();
        }
        self.queue.push_back(r);
    }

    /// Nothing that waits is sent any more.
    fn forget(&mut self) {
        self.queue.clear();
        self.stuck = None;
        self.release |= self.sent.holds();
    }

    /// The computer may know nothing of what we sent.
    fn lose(&mut self) {
        self.queue.clear();
        self.stuck = None;
        self.silent = false;
        self.release = true;
    }

    fn waits(&self) -> bool {
        self.release || !self.queue.is_empty()
    }

    /// Sends what it can. An error means that there is no connection.
    fn work(&mut self, now: Instant) -> io::Result<()> {
        while self.waits() && now >= self.due {
            let r = match self.queue.front() {
                Some(r) if !self.release => *r,
                _ => self.sent.released(),
            };
            let (bytes, rest) = r.bytes();
            match self.node.write(&bytes) {
                Ok(()) => {
                    self.sent = r.still();
                    self.stuck = None;
                    self.silent = false;
                    self.due = now + self.pace;
                    if self.release {
                        self.release = false;
                    } else if let Some(rest) = rest {
                        self.queue[0] = rest;
                    } else {
                        self.queue.pop_front();
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    let since = *self.stuck.get_or_insert(now);
                    self.due = now + AGAIN;
                    let text = self.queue.len() >= TEXT;
                    if now >= since + if text { STALE_TEXT } else { STALE } {
                        // The rest of it may still be on its way.
                        self.full = text.then_some(now);
                        self.queue.clear();
                        self.release = true;
                        self.silent |= now >= since + SILENT;
                        self.due = now + RELEASE_AGAIN;
                    }
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

/// The keyboard and both mice.
pub struct Hid<N, B> {
    keyboard: Line<N>,
    relative: Line<N>,
    absolute: Line<N>,
    bus: B,
    usb: Usb,
    looked: Option<Instant>,
    woke: Option<Instant>,
    /// The kernel refused a report although it says that there is a connection. That is so while the computer sets the device up.
    refused: bool,
    /// What the computer said since it is connected.
    locks: Option<Locks>,
}

impl<N: Node, B: Bus> Hid<N, B> {
    pub fn new([keyboard, relative, absolute]: [N; 3], bus: B, tuning: Tuning) -> Self {
        let (now, zero) = (Instant::now(), Duration::ZERO);
        Hid {
            keyboard: Line::new(keyboard, Report::NO_KEYS, tuning.key_pace, now),
            relative: Line::new(relative, Report::NO_MOVE, zero, now),
            absolute: Line::new(absolute, Report::NO_PLACE, zero, now),
            bus,
            usb: Usb::Unplugged,
            looked: None,
            woke: None,
            refused: false,
            locks: None,
        }
    }

    fn lines(&mut self) -> [&mut Line<N>; 3] {
        [&mut self.keyboard, &mut self.relative, &mut self.absolute]
    }

    fn look(&mut self, now: Instant) {
        if self.looked.is_some_and(|t| now < t + LOOK) {
            return;
        }
        self.looked = Some(now);
        let [lights, ..] = self.lines().map(|l| l.node.lights());
        let mut usb = self.bus.state();
        // After this look, so what was read now can be from before. The next computer may say it at once, also while it still refuses reports.
        if usb == Usb::Unplugged {
            self.locks = None;
        } else if let Some(b) = lights {
            self.locks = Some(Locks::from_lights(b));
        }
        if self.refused {
            let nothing = Report::NO_KEYS.bytes().0;
            if usb == Usb::Ready && self.keyboard.node.write(&nothing).is_err() {
                usb = Usb::Unplugged;
            }
            self.refused = usb == Usb::Unplugged;
        }
        if usb != self.usb {
            gluur_core::log!("input: USB is {usb:?}");
            // After a new connection the computer must hear that nothing is down. What waited is too old.
            self.lines().into_iter().for_each(Line::lose);
            self.usb = usb;
        }
    }

    /// One report of a key that somebody pressed wakes a sleeping computer, but does not arrive itself. A release must not wake it.
    fn wake(&mut self, now: Instant) {
        let pressed = self.keyboard.queue.iter().find(|r| r.holds());
        if let Some(r) = pressed
            && self.woke.is_none_or(|t| now >= t + WAKE_AGAIN)
        {
            self.woke = Some(now);
            let _ = self.keyboard.node.write(&r.bytes().0);
        }
        self.lines().into_iter().for_each(Line::lose);
    }
}

impl<N: Node, B: Bus> InputSink for Hid<N, B> {
    fn send(&mut self, event: &ToInput, now: Instant) -> io::Result<()> {
        match *event {
            ToInput::Keyboard { modifiers, keys }
            | ToInput::Typed {
                modifiers, keys, ..
            } => {
                self.keyboard.add(Report::Keyboard { modifiers, keys }, now);
            }
            ToInput::Mouse {
                buttons,
                x,
                y,
                wheel,
            } => {
                self.relative.forget();
                self.absolute.add(
                    Report::Absolute {
                        buttons,
                        x,
                        y,
                        wheel: wheel.into(),
                    },
                    now,
                );
            }
            ToInput::Move {
                buttons,
                dx,
                dy,
                wheel,
            } => {
                self.absolute.forget();
                self.relative.add(
                    Report::Relative {
                        buttons,
                        dx: dx.into(),
                        dy: dy.into(),
                        wheel: wheel.into(),
                    },
                    now,
                );
            }
            ToInput::Release | ToInput::Silent => {
                self.lines().into_iter().for_each(Line::forget);
            }
            ToInput::Press(_) | ToInput::Supply(_) => {}
        }
        self.work(now)
    }

    fn work(&mut self, now: Instant) -> io::Result<()> {
        self.look(now);
        match self.usb {
            Usb::Unplugged => {
                self.lines().into_iter().for_each(Line::lose);
            }
            Usb::Asleep => self.wake(now),
            Usb::Ready | Usb::Quiet => {
                let results = self.lines().map(|l| l.work(now));
                if results.iter().any(Result::is_err) {
                    self.refused = true;
                    self.usb = Usb::Unplugged;
                    self.locks = None;
                    self.lines().into_iter().for_each(Line::lose);
                }
            }
        }
        Ok(())
    }

    fn next(&self) -> Option<Instant> {
        if self.usb != Usb::Ready {
            return None;
        }
        let lines = [&self.keyboard, &self.relative, &self.absolute];
        let waiting = lines.into_iter().filter(|l| l.waits());
        waiting.map(|l| l.due).min()
    }

    fn usb(&self) -> Option<Usb> {
        Some(match self.usb {
            Usb::Ready if self.keyboard.silent => Usb::Quiet,
            usb => usb,
        })
    }

    fn locks(&self) -> Option<Locks> {
        self.locks.filter(|_| self.usb != Usb::Unplugged)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    /// What the kernel and a computer do, as in the tables of s8-host-control.md, 5.
    struct Computer {
        usb: Usb,
        now: Instant,
        /// It fetches a report this often.
        every: Duration,
        /// One report per node waits in the kernel until then.
        fetch: [Option<Instant>; 3],
        got: [Vec<(Instant, Vec<u8>)>; 3],
        /// Writes while it slept.
        woken: usize,
        /// The stock kernel says "not now" without a connection, ours says something else.
        stock: bool,
        /// It says that there is a connection, and takes nothing.
        refuses: bool,
        /// What it sent and nobody has read.
        lights: Vec<u8>,
    }

    #[derive(Clone)]
    struct Shared(Rc<RefCell<Computer>>);
    struct End(Shared, usize);

    impl Node for End {
        fn write(&mut self, report: &[u8]) -> io::Result<()> {
            let mut c = self.0.0.borrow_mut();
            let (now, i) = (c.now, self.1);
            if c.usb == Usb::Asleep {
                c.woken += 1;
            }
            if c.refuses || (c.usb == Usb::Unplugged && !c.stock) {
                return Err(io::Error::other("no connection"));
            }
            if c.usb != Usb::Ready || c.fetch[i].is_some_and(|t| now < t) {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            c.fetch[i] = Some(now + c.every);
            c.got[i].push((now, report.to_vec()));
            Ok(())
        }
        fn lights(&mut self) -> Option<u8> {
            let mut c = self.0.0.borrow_mut();
            (self.1 == 0)
                .then(|| c.lights.drain(..).next_back())
                .flatten()
        }
    }

    impl Bus for Shared {
        fn state(&mut self) -> Usb {
            self.0.borrow().usb
        }
    }

    struct Test {
        c: Shared,
        hid: Hid<End, Shared>,
    }

    const MS: Duration = Duration::from_millis(1);

    impl Test {
        fn new(stock: bool, pace: u64) -> Self {
            let c = Shared(Rc::new(RefCell::new(Computer {
                usb: Usb::Ready,
                now: Instant::now(),
                every: MS,
                fetch: [None; 3],
                got: Default::default(),
                woken: 0,
                stock,
                refuses: false,
                lights: Vec::new(),
            })));
            let ends = [0, 1, 2].map(|i| End(c.clone(), i));
            let key_pace = Duration::from_millis(pace);
            let hid = Hid::new(ends, c.clone(), Tuning { key_pace });
            let mut t = Test { c, hid };
            t.run(5 * MS);
            t.forget();
            t
        }

        fn now(&self) -> Instant {
            self.c.0.borrow().now
        }

        fn forget(&mut self) {
            self.c.0.borrow_mut().got = Default::default();
        }

        /// Like the loop of the input role.
        fn run(&mut self, time: Duration) {
            let end = self.now() + time;
            loop {
                self.hid.work(self.now()).unwrap();
                let look = self.now() + 130 * MS;
                let next = self.hid.next().unwrap_or(look).min(look).max(self.now());
                self.c.0.borrow_mut().now = next.min(end);
                if next >= end {
                    return;
                }
            }
        }

        fn send(&mut self, e: ToInput) {
            self.hid.send(&e, self.now()).unwrap();
        }

        fn key(&mut self, k: u8) {
            self.send(ToInput::Keyboard {
                modifiers: 0,
                keys: [k, 0, 0, 0, 0, 0],
            });
        }

        fn mouse(&mut self, buttons: u8, x: u16) {
            let (y, wheel) = (1, 0);
            self.send(ToInput::Mouse {
                buttons,
                x,
                y,
                wheel,
            });
        }

        fn got(&self, i: usize) -> Vec<Vec<u8>> {
            let c = self.c.0.borrow();
            c.got[i].iter().map(|(_, r)| r.clone()).collect()
        }

        /// The first key of each keyboard report.
        fn keys(&self) -> Vec<u8> {
            self.got(0).iter().map(|r| r[2]).collect()
        }

        fn set(&mut self, usb: Usb) {
            self.c.0.borrow_mut().usb = usb;
        }
    }

    #[test]
    fn a_long_text_arrives_complete_and_not_too_fast() {
        let mut t = Test::new(true, 10);
        let text: Vec<u8> = (0..4000)
            .map(|i| {
                if i % 2 == 0 {
                    4 + (i / 2 % 26) as u8
                } else {
                    0
                }
            })
            .collect();
        for k in &text {
            t.key(*k);
        }
        t.run(Duration::from_secs(41));
        assert_eq!(t.keys(), text);
        let c = t.c.0.borrow();
        assert!(c.got[0].windows(2).all(|w| w[1].0 - w[0].0 >= 10 * MS));
    }

    #[test]
    fn a_text_ends_when_everything_is_released() {
        let mut t = Test::new(true, 10);
        for _ in 0..1000 {
            t.key(4);
            t.key(0);
        }
        t.run(Duration::from_millis(105));
        t.send(ToInput::Release);
        t.run(Duration::from_secs(1));
        assert!(t.keys().len() < 15);
        assert_eq!(t.keys().last(), Some(&0));
    }

    #[test]
    fn a_slow_computer_gets_the_newest_place_and_every_click() {
        let mut t = Test::new(true, 0);
        t.c.0.borrow_mut().every = 10 * MS;
        for x in 0..100 {
            // Pressed at 40, released at 41.
            t.mouse(u8::from(x == 40), x);
            t.run(MS);
        }
        t.run(20 * MS);
        let got = t.got(2);
        assert!(got.len() < 16, "{}", got.len());
        assert_eq!(got.last().unwrap()[1], 99);
        let buttons: Vec<u8> = got.iter().map(|r| r[0]).collect();
        assert_eq!(buttons.iter().filter(|b| **b == 1).count(), 1);
    }

    #[test]
    fn repeated_reports_are_sent_once() {
        let mut t = Test::new(true, 0);
        for _ in 0..5 {
            t.key(4);
            t.mouse(1, 7);
            t.run(1000 * MS);
        }
        assert_eq!((t.got(0).len(), t.got(2).len()), (1, 1));
    }

    #[test]
    fn the_other_mouse_lets_go() {
        let mut t = Test::new(true, 0);
        t.mouse(1, 500);
        t.run(5 * MS);
        t.send(ToInput::Move {
            buttons: 0,
            dx: 3,
            dy: -3,
            wheel: 0,
        });
        t.run(5 * MS);
        assert_eq!(t.got(2).last().unwrap()[..3], [0, 0xf4, 1]);
        assert_eq!(t.got(1), [[0, 3, 0xfd, 0]]);
    }

    #[test]
    fn a_short_pause_does_not_break_a_text() {
        for (pause, whole) in [(900, true), (1200, false)] {
            let mut t = Test::new(true, 10);
            for _ in 0..50 {
                t.key(4);
                t.key(0);
            }
            t.run(Duration::from_millis(200));
            let far = t.now() + Duration::from_millis(pause);
            t.c.0.borrow_mut().fetch = [Some(far); 3];
            t.run(Duration::from_secs(4));
            assert_eq!(t.keys().len() == 100, whole);
            assert_eq!(t.keys().last(), Some(&0));
        }
    }

    /// As our kernel does while the computer sets the device up.
    #[test]
    fn it_counts_as_unplugged_until_a_report_is_taken() {
        let mut t = Test::new(false, 0);
        t.c.0.borrow_mut().refuses = true;
        t.key(4);
        t.run(Duration::from_secs(1));
        assert_eq!(t.hid.usb(), Some(Usb::Unplugged));
        t.c.0.borrow_mut().refuses = false;
        t.run(Duration::from_secs(1));
        assert_eq!(t.hid.usb(), Some(Usb::Ready));
        assert!(t.keys().iter().all(|k| *k == 0));
    }

    /// The computer stops to fetch reports without a word, while a key is down.
    #[test]
    fn nothing_old_is_sent_after_a_pause_and_the_key_is_released_first() {
        for stock in [true, false] {
            let mut t = Test::new(stock, 0);
            t.key(4);
            t.run(2 * MS);
            let far = t.now() + Duration::from_secs(2);
            t.c.0.borrow_mut().fetch = [Some(far); 3];
            for k in [0, 5, 0, 6] {
                t.key(k);
                t.mouse(1, 1);
                t.run(30 * MS);
            }
            t.run(Duration::from_secs(3));
            assert_eq!(t.keys(), [4, 0]);
            assert_eq!(t.got(2).last().unwrap()[0], 0);
            t.key(7);
            t.run(5 * MS);
            assert_eq!(t.keys(), [4, 0, 7]);
        }
    }

    /// As a BIOS that has set the device up and is not ready for the keyboard.
    #[test]
    fn a_computer_that_does_not_read_keys_is_quiet_until_it_does() {
        let mut t = Test::new(false, 0);
        let far = t.now() + Duration::from_secs(5);
        t.c.0.borrow_mut().fetch = [Some(far); 3];
        // Nobody can know it before a key.
        t.run(Duration::from_secs(1));
        assert_eq!(t.hid.usb(), Some(Usb::Ready));
        t.mouse(0, 9);
        t.run(Duration::from_secs(1));
        assert_eq!(t.hid.usb(), Some(Usb::Ready));
        t.key(4);
        t.run(200 * MS);
        assert_eq!(t.hid.usb(), Some(Usb::Ready));
        t.run(300 * MS);
        assert_eq!(t.hid.usb(), Some(Usb::Quiet));
        t.key(0);
        t.run(Duration::from_secs(1));
        assert_eq!(t.hid.usb(), Some(Usb::Quiet));
        t.run(Duration::from_secs(3));
        assert_eq!(t.hid.usb(), Some(Usb::Ready));
        assert!(t.keys().iter().all(|k| *k == 0));
        t.key(5);
        t.run(5 * MS);
        assert_eq!(t.keys().last(), Some(&5));
    }

    #[test]
    fn a_new_connection_begins_with_nothing_pressed() {
        for stock in [true, false] {
            let mut t = Test::new(stock, 0);
            t.key(4);
            t.run(5 * MS);
            t.set(Usb::Unplugged);
            t.key(5);
            t.run(Duration::from_secs(1));
            assert_eq!(t.hid.usb(), Some(Usb::Unplugged));
            t.forget();
            t.set(Usb::Ready);
            t.run(Duration::from_secs(1));
            assert!(!t.keys().is_empty() && t.keys().iter().all(|k| *k == 0));
            assert_eq!((t.got(1).len(), t.got(2).len()), (1, 1));
            t.forget();
            t.key(6);
            t.run(5 * MS);
            assert_eq!(t.keys(), [6]);
        }
    }

    #[test]
    fn the_lights_are_those_of_this_connection() {
        let mut t = Test::new(false, 0);
        let caps = |t: &Test| t.hid.locks().map(|l| l.caps);
        t.key(0x39);
        t.run(500 * MS);
        assert_eq!(caps(&t), None, "a computer that never says it");
        t.c.0.borrow_mut().lights = vec![1, 3, 0x1a];
        t.run(200 * MS);
        let last = Locks {
            num: false,
            caps: true,
            scroll: false,
        };
        assert_eq!(t.hid.locks(), Some(last));
        t.set(Usb::Asleep);
        t.run(500 * MS);
        assert_eq!(caps(&t), Some(true));
        // The last word of a computer that is gone does not count for the next one.
        t.c.0.borrow_mut().lights = vec![0];
        t.set(Usb::Unplugged);
        t.run(200 * MS);
        assert_eq!(caps(&t), None);
        t.set(Usb::Ready);
        t.run(500 * MS);
        assert_eq!(caps(&t), None);
        // While it sets the device up it may say it before it takes the first report.
        t.c.0.borrow_mut().refuses = true;
        t.key(4);
        t.run(200 * MS);
        t.c.0.borrow_mut().lights = vec![2];
        t.run(200 * MS);
        assert_eq!((t.hid.usb(), caps(&t)), (Some(Usb::Unplugged), None));
        t.c.0.borrow_mut().refuses = false;
        t.run(500 * MS);
        assert_eq!((t.hid.usb(), caps(&t)), (Some(Usb::Ready), Some(true)));
    }

    #[test]
    fn only_a_pressed_key_wakes_the_computer() {
        let mut t = Test::new(true, 0);
        t.key(4);
        t.run(5 * MS);
        t.set(Usb::Asleep);
        t.run(Duration::from_secs(5));
        t.send(ToInput::Release);
        t.mouse(1, 2);
        t.run(Duration::from_secs(5));
        assert_eq!(t.c.0.borrow().woken, 0);
        t.key(5);
        t.key(0);
        t.key(6);
        t.run(200 * MS);
        assert_eq!(t.c.0.borrow().woken, 1);
        t.forget();
        t.set(Usb::Ready);
        t.run(Duration::from_secs(1));
        assert_eq!(t.keys(), [0]);
    }

    #[test]
    fn too_much_text_leaves_nothing_down() {
        let mut t = Test::new(true, 10);
        for i in 0..3 * WAITING {
            t.key(4 + (i % 20) as u8);
        }
        t.run(Duration::from_secs(1));
        assert_eq!(t.keys(), [0; 0], "a part of a text can mean anything");
        t.key(5);
        t.key(0);
        t.run(Duration::from_secs(1));
        assert_eq!(t.keys(), [5, 0]);
    }
}
