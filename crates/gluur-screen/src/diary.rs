//! What a screen with colours remembers for its graphs and lists. It is gone after a restart.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use gluur_core::power::Computer;
use gluur_core::screen::{Place, Seen};
use gluur_core::video::Signal;

use crate::scene::picture;

/// What the device says about itself. What is `None` could not be read.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Vitals {
    /// Degrees Celsius.
    pub temperature: Option<i32>,
    /// Of the processor, in percent, since the last time.
    pub busy: Option<u8>,
    /// Megabytes.
    pub memory: Option<(u32, u32)>,
    /// Seconds since the start.
    pub up: u64,
    pub traffic: Option<Traffic>,
    /// Megabits per second. `None`: there is no cable, or nobody knows.
    pub link: Option<u32>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Traffic {
    /// Kilobits per second since the last time, out and in.
    pub out: u32,
    pub into: u32,
    /// Megabytes since the start.
    pub sent: u64,
}

/// So many measurements are in a graph.
pub(crate) const POINTS: usize = 60;
/// Lines in the list of what happened.
pub(crate) const EVENTS: usize = 5;
pub(crate) const DAY: Duration = Duration::from_secs(24 * 3600);
/// A computer that changes all the time must not fill the memory.
const CHANGES: usize = 200;

#[derive(Debug)]
pub(crate) struct Diary {
    pub now: Vitals,
    pub busy: VecDeque<u8>,
    pub out: VecDeque<u32>,
    pub into: VecDeque<u32>,
    /// The last one is the first.
    pub events: VecDeque<(Instant, String)>,
    /// When the computer was turned on or off. The first one is what we found.
    pub computer: VecDeque<(Instant, bool)>,
    signal: Signal,
    is: Computer,
}

fn push<T>(list: &mut VecDeque<T>, new: T) {
    if list.len() == POINTS {
        list.pop_front();
    }
    list.push_back(new);
}

impl Diary {
    pub fn new(now: Instant) -> Self {
        Diary {
            now: Vitals::default(),
            busy: VecDeque::new(),
            out: VecDeque::new(),
            into: VecDeque::new(),
            events: [(now, "Started".to_owned())].into(),
            computer: VecDeque::new(),
            signal: Signal::Unknown,
            is: Computer::Unknown,
        }
    }

    pub fn measured(&mut self, v: Vitals) {
        self.now = v;
        push(&mut self.busy, v.busy.unwrap_or(0));
        let t = v.traffic.unwrap_or_default();
        push(&mut self.out, t.out);
        push(&mut self.into, t.into);
    }

    fn event(&mut self, text: impl Into<String>, now: Instant) {
        self.events.push_front((now, text.into()));
        self.events.truncate(EVENTS);
    }

    pub fn place(&mut self, old: Option<&Place>, new: &Place, now: Instant) {
        let there = |p: &Place| p.address.is_some() || p.v6;
        let was = old.map(there);
        if was == Some(there(new)) && old.is_some_and(|o| o.address == new.address) {
            return;
        }
        match (was, there(new)) {
            (Some(true), true) => self.event("New address", now),
            (_, true) => self.event("Network found", now),
            (Some(true), false) => self.event("Network lost", now),
            (_, false) => {}
        }
    }

    /// `old` is `None` if there is nothing to compare with.
    pub fn seen(&mut self, old: Option<&Seen>, new: &Seen, now: Instant) {
        // What is not known for a moment is no news.
        if new.signal != Signal::Unknown && new.signal != self.signal {
            match new.signal {
                Signal::None if self.signal == Signal::Unknown => {}
                Signal::None => self.event("Picture lost", now),
                s => self.event(format!("Picture {}", picture(s)), now),
            }
            self.signal = new.signal;
        }
        if new.computer != Computer::Unknown && new.computer != self.is {
            let on = new.computer != Computer::Off;
            if self.is != Computer::Unknown {
                let text = match new.computer {
                    Computer::Off => "Computer off",
                    Computer::Blinking => "Computer asleep",
                    _ => "Computer on",
                };
                self.event(text, now);
            }
            if self.computer.back().map(|c| c.1) != Some(on) {
                if self.computer.len() == CHANGES {
                    self.computer.pop_front();
                }
                self.computer.push_back((now, on));
            }
            self.is = new.computer;
        }
        let Some(old) = old else { return };
        if old.logins != new.logins {
            self.event("Someone logged in", now);
        }
        if old.taken != new.taken && new.control.is_some() {
            self.event("Control taken", now);
        }
        if new.failed && !old.failed {
            self.event("Update failed", now);
        }
    }

    /// Since when the computer is on or off, if we saw it change.
    pub fn since(&self) -> Option<Instant> {
        (self.computer.len() > 1).then(|| self.computer.back().map(|c| c.0))?
    }

    /// When it was on during the last day, in parts of this length.
    pub fn day(&self, now: Instant, length: u32) -> Vec<(u16, u16)> {
        let at = |t: Instant| {
            let ago = now.saturating_duration_since(t).min(DAY).as_secs();
            (u64::from(length) * (DAY.as_secs() - ago) / DAY.as_secs()) as u16
        };
        let ends = self.computer.iter().skip(1).map(|c| c.0).chain([now]);
        let all = self.computer.iter().zip(ends);
        all.filter(|(c, _)| c.1)
            .map(|(c, end)| (at(c.0), at(end)))
            .filter(|(from, to)| to > from)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keeper::tests::nothing;

    #[test]
    fn it_remembers_what_happened_and_forgets_the_oldest() {
        let t = Instant::now();
        let hour = Duration::from_secs(3600);
        let mut d = Diary::new(t);
        let is = |computer| Seen {
            computer,
            ..nothing()
        };
        d.seen(None, &is(Computer::On), t);
        assert_eq!((d.events.len(), d.since()), (1, None));
        d.seen(None, &is(Computer::Unknown), t + hour);
        d.seen(None, &is(Computer::On), t + hour);
        assert_eq!(d.events.len(), 1, "nothing is new");
        d.seen(None, &is(Computer::Off), t + 6 * hour);
        assert_eq!(d.since(), Some(t + 6 * hour));
        assert_eq!(d.events[0].1, "Computer off");
        assert_eq!(d.day(t + 12 * hour, 240), [(120, 180)]);
        assert_eq!(d.day(t + 27 * hour, 240), [(0, 30)]);
        assert_eq!(d.day(t + 40 * hour, 240), []);
        let mut last = nothing();
        for i in 1..9 {
            let new = Seen { logins: i, ..last };
            d.seen(Some(&last), &new, t + 7 * hour);
            last = new;
        }
        assert_eq!(d.events.len(), EVENTS);
        for _ in 0..100 {
            d.measured(Vitals::default());
        }
        assert_eq!(d.busy.len(), POINTS);
    }
}
