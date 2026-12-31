use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gluur_core::power::{Computer, Press, Usb};
use gluur_core::screen::{Keys, Setup, Space};
use gluur_core::video::{Signal, Small};

use crate::touched::{FORCE, HOLD, Key, View};
use crate::{Light, Page, Touched};

/// The face at one moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Face {
    pub mood: Mood,
    /// How far the lids are closed, up to [`Face::CLOSED`].
    pub lids: u8,
    /// Where it looks, from the usual place.
    pub look: (i8, i8),
}

impl Face {
    pub const CLOSED: u8 = 8;

    pub(crate) const fn still(mood: Mood) -> Self {
        Face {
            mood,
            lids: 0,
            look: (0, 0),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mood {
    Asleep,
    Awake,
    /// Looks at the computer.
    Aside,
    Worried,
    /// Looks at what it does.
    Down,
}

/// Everything that a picture shows. Two equal ones look the same, so nobody has to draw again to find that out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scene {
    Setup {
        face: Face,
        title: &'static str,
        /// For the code that a phone can read.
        code: Option<String>,
        lines: [String; 2],
    },
    Main {
        face: Face,
        lit: bool,
        title: String,
        problem: bool,
        text: String,
    },
    InUse {
        face: Face,
        time: String,
    },
    Vitals {
        /// It is so warm that somebody should know.
        hot: bool,
        temperature: Option<i32>,
        memory: Option<(u32, u32)>,
        up: String,
        /// In percent, the newest one last.
        busy: Vec<u8>,
    },
    Traffic {
        /// Numbers, and what they count.
        out: (String, &'static str),
        into: (String, &'static str),
        link: String,
        sent: String,
        address: String,
        /// How high the graphs are, in parts of 256, the newest one last.
        graphs: [Vec<u16>; 2],
    },
    Picture {
        face: Face,
        /// Small, from the attached computer. There is no face then.
        live: Option<Arc<Small>>,
        lit: bool,
        title: String,
        watching: String,
        pictures: String,
        data: String,
    },
    Storage {
        /// Whether it is on a card, how full it is in percent, and what is free.
        images: Option<(Option<bool>, u8, String)>,
        settings: Option<(Option<bool>, u8, String)>,
        drive: String,
    },
    Computer {
        title: &'static str,
        time: String,
        /// What the two cables do, and whether that is good.
        cables: [(&'static str, bool); 2],
        /// Num, Caps and Scroll.
        locks: Option<[bool; 3]>,
        /// When it was on during the last day, in pixels of [`DAY_WIDTH`].
        day: Vec<(u16, u16)>,
    },
    Events {
        /// How long ago, and what.
        rows: Vec<(String, String)>,
    },
    Power {
        title: &'static str,
        hint: &'static str,
        keys: Keys,
        /// The key that somebody holds, how much of it is filled, in parts of 256, and whether it is about cutting the power.
        held: Option<(bool, u16, bool)>,
    },
    Update {
        percent: u8,
    },
}

/// A scene, and which of how many pages it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sheet {
    pub scene: Scene,
    /// `None`: there is no other page now.
    pub page: Option<(u8, u8)>,
}

pub(crate) const DAY_WIDTH: u16 = 212;

/// A picture of a movement.
const FRAME: Duration = Duration::from_millis(50);

// Milliseconds. The two do not have the same length, so it does not look like a machine.
const BLINK_EVERY: u64 = 5000;
const BLINK: u64 = 300;
const LOOK_EVERY: u64 = 7000;
/// From, to, and where it looks then.
const LOOKS: [(u64, u64, (i32, i32)); 2] = [(3360, 4340, (-9, 4)), (4900, 6160, (8, 14))];
/// So long the eyes need for the way.
const WAY: u64 = 200;

/// The lids and the look at this time.
fn moved(t: u64) -> (u8, (i8, i8)) {
    let b = t % BLINK_EVERY;
    let from = BLINK_EVERY - BLINK;
    let lids = if b >= from {
        let half = BLINK / 2;
        let near = half - (b - from).abs_diff(half);
        (u64::from(Face::CLOSED) * near / half) as u8
    } else {
        0
    };
    let l = t % LOOK_EVERY;
    let mut look = (0, 0);
    for (from, to, there) in LOOKS {
        let part = if l < from { 0 } else { (l - from).min(WAY) };
        let part = part.min((to + WAY).saturating_sub(l)) as i32;
        look = (
            look.0 + there.0 * part / WAY as i32,
            look.1 + there.1 * part / WAY as i32,
        );
    }
    (lids, (look.0 as i8, look.1 as i8))
}

/// How long until the face moves again. During a movement that is the next picture.
fn still_for(t: u64) -> Duration {
    let ways = LOOKS.iter().flat_map(|(from, to, _)| [*from, *to]);
    let ways = ways.map(|from| (from, WAY, LOOK_EVERY));
    let all = ways.chain([(BLINK_EVERY - BLINK, BLINK, BLINK_EVERY)]);
    let next = all.map(|(from, long, every)| {
        let at = t % every;
        if (from..from + long).contains(&at) {
            0
        } else {
            (from + every - at) % every
        }
    });
    Duration::from_millis(next.min().unwrap_or(0)).max(FRAME)
}

fn words(name: &str, port: Option<u16>) -> String {
    match port {
        Some(p) if !name.is_empty() => format!("{name}:{p}"),
        _ => name.to_owned(),
    }
}

/// A short time, as in "for 3 h".
fn short(t: Duration) -> String {
    match t.as_secs() {
        0..60 => "now".into(),
        s @ 60..3600 => format!("{} min", s / 60),
        s @ 3600..86400 => format!("{} h", s / 3600),
        s => format!("{} d", s / 86400),
    }
}

/// The two largest parts of it.
fn long(seconds: u64) -> String {
    let (d, h, m) = (seconds / 86400, seconds / 3600 % 24, seconds / 60 % 60);
    match (d, h) {
        (0, 0) => format!("{m} min"),
        (0, _) => format!("{h}h {m:02}m"),
        _ => format!("{d}d {h}h"),
    }
}

fn rate(kilobits: u32) -> (String, &'static str) {
    match kilobits {
        k @ 0..1000 => (k.to_string(), "kbit/s"),
        k @ 1000..100_000 => (format!("{}.{}", k / 1000, k / 100 % 10), "Mbit/s"),
        k => ((k / 1000).to_string(), "Mbit/s"),
    }
}

fn size(megabytes: u64) -> String {
    match megabytes {
        m @ 0..1000 => format!("{m} MB"),
        m @ 1000..100_000 => format!("{}.{} GB", m / 1000, m / 100 % 10),
        m => format!("{} GB", m / 1000),
    }
}

/// Both graphs have the same scale. Its square root, so that a little is seen beside a lot.
fn heights(all: [&VecDeque<u32>; 2]) -> [Vec<u16>; 2] {
    let most = all.iter().flat_map(|l| l.iter()).max();
    // Without a lower end, silence would look like a storm.
    let most = f64::from(most.copied().unwrap_or(0).max(500)).sqrt();
    all.map(|l| {
        l.iter()
            .map(|v| (256. * f64::from(*v).sqrt() / most) as u16)
            .collect()
    })
}

fn full(s: Option<Space>) -> Option<(Option<bool>, u8, String)> {
    let s = s?;
    let used = u64::from(s.all.saturating_sub(s.free));
    let part = (100 * used).div_ceil(u64::from(s.all.max(1))).min(100);
    Some((s.card, part as u8, format!("{} free", size(s.free.into()))))
}

pub(crate) fn picture(signal: Signal) -> String {
    match signal {
        Signal::Unknown => "?".into(),
        Signal::None => "None".into(),
        Signal::Unusable(_) => "Bad size".into(),
        // The usual names are only for the usual shape.
        Signal::Active { width, height, fps } if u32::from(width) * 9 == u32::from(height) * 16 => {
            format!("{height}p{fps}")
        }
        Signal::Active { width, height, .. } => format!("{width}x{height}"),
    }
}

fn so_long(minutes: u64) -> String {
    match minutes {
        0 => "just started".into(),
        1 => "for 1 minute".into(),
        2..60 => format!("for {minutes} minutes"),
        60..120 => "for 1 hour".into(),
        _ => format!("for {} hours", minutes / 60),
    }
}

impl Touched {
    /// What it shows now.
    pub fn scene(&self, now: Instant) -> Scene {
        let k = &self.keeper;
        let (lids, look) = match self.light(now) {
            Light::Bright => moved(now.saturating_duration_since(self.start).as_millis() as u64),
            _ => (0, (0, 0)),
        };
        let face = |mood| match mood {
            Mood::Awake | Mood::Aside => Face { mood, lids, look },
            _ => Face::still(mood),
        };
        let name = k.place.as_ref().map_or("", |p| &p.name);
        let number = k.place.as_ref().and_then(|p| p.address);
        let number = number.map(|a| a.to_string());
        let v6 = k.place.as_ref().is_some_and(|p| p.v6);
        let address = match &number {
            Some(a) => words(a, k.port),
            None if v6 => "IPv6 only".into(),
            None => String::new(),
        };
        let name = words(name, k.port);

        if let Some(percent) = k.seen.and_then(|s| s.update) {
            return Scene::Update { percent };
        }
        if let Some((press, _)) = self.said {
            return Scene::Main {
                face: face(Mood::Awake),
                lit: true,
                title: match press {
                    Press::Short => "Power pressed",
                    Press::Long => "Forced off",
                    Press::Reset => "Reset pressed",
                }
                .into(),
                problem: false,
                text: String::new(),
            };
        }
        if k.place.is_some() && number.is_none() && !v6 {
            // A person at the device can do something about that, and nobody else.
            if self.view() == View::Face || k.page() == Page::Setup {
                return Scene::Main {
                    face: face(Mood::Worried),
                    lit: false,
                    title: "No network".into(),
                    problem: true,
                    text: "Check the cable".into(),
                };
            }
        }
        if k.page() == Page::Setup {
            let closed = k.seen.is_some_and(|s| s.setup == Setup::Closed);
            let code = number.filter(|_| !closed);
            let mut lines = [name, address];
            if lines[0].is_empty() {
                lines.swap(0, 1);
            }
            return Scene::Setup {
                face: face(Mood::Awake),
                title: if closed {
                    "Setup is closed"
                } else {
                    "Set me up"
                },
                code: code.map(|a| format!("HTTPS://{}", words(&a, k.port))),
                lines,
            };
        }
        let viewers = k.seen.map_or(0, |s| s.viewers);
        let lit = viewers > 0 || k.control.is_some();
        match self.view() {
            View::Face => {
                if let Some(since) = k.control {
                    let minutes = now.saturating_duration_since(since).as_secs() / 60;
                    return Scene::InUse {
                        face: face(Mood::Aside),
                        time: so_long(minutes),
                    };
                }
                // The eyes are shut if there is nothing to see. Yellow says that somebody watches.
                let asleep = !lit
                    && k.seen.is_some_and(|s| match s.signal {
                        Signal::Active { .. } => false,
                        Signal::None => true,
                        _ => matches!(s.computer, Computer::Off | Computer::Blinking),
                    });
                let or = |a: String, b: String| if a.is_empty() { b } else { a };
                Scene::Main {
                    face: face(if asleep { Mood::Asleep } else { Mood::Awake }),
                    lit,
                    title: match (viewers, k.seen) {
                        (_, None) => "Starting".into(),
                        (0, _) if asleep => "No picture".into(),
                        (0, _) => "Ready".into(),
                        (n, _) => format!("{n} watching"),
                    },
                    problem: false,
                    text: if lit {
                        or(name, address)
                    } else if number.is_some() {
                        address
                    } else {
                        or(name, address)
                    },
                }
            }
            View::Vitals => {
                let v = &self.diary.now;
                Scene::Vitals {
                    hot: v.temperature.is_some_and(|t| t >= HOT),
                    temperature: v.temperature,
                    memory: v.memory,
                    up: long(v.up),
                    busy: self.diary.busy.iter().copied().collect(),
                }
            }
            View::Traffic => {
                let v = &self.diary.now;
                let t = v.traffic.unwrap_or_default();
                Scene::Traffic {
                    out: rate(t.out),
                    into: rate(t.into),
                    link: v.link.map_or("No link".into(), |l| format!("{l} Mbit")),
                    sent: format!("{} sent", size(t.sent)),
                    address: or_none(address),
                    graphs: heights([&self.diary.out, &self.diary.into]),
                }
            }
            View::Picture => {
                let signal = k.seen.map_or(Signal::Unknown, |s| s.signal);
                let is = matches!(signal, Signal::Active { .. });
                let (data, unit) = rate(self.facts.kilobits);
                Scene::Picture {
                    face: face(if is { Mood::Awake } else { Mood::Asleep }),
                    live: self.live.clone().filter(|_| is),
                    lit: is,
                    title: match signal {
                        Signal::None => "No picture".into(),
                        s => picture(s),
                    },
                    watching: match viewers {
                        0 => "Nobody watches".into(),
                        n => format!("{n} watching"),
                    },
                    pictures: match (viewers, self.facts.pictures) {
                        (0, _) => String::new(),
                        (_, n) => format!("{n} pictures/s"),
                    },
                    data: if viewers == 0 {
                        String::new()
                    } else {
                        format!("{data} {unit}")
                    },
                }
            }
            View::Storage => Scene::Storage {
                images: full(self.facts.images),
                settings: full(self.facts.settings),
                drive: self.facts.drive.clone(),
            },
            View::Computer => {
                let ago = |t| now.saturating_duration_since(t);
                Scene::Computer {
                    title: self.computer_is(),
                    time: self.diary.since().map_or(String::new(), |t| {
                        match short(ago(t)).as_str() {
                            "now" => "just now".into(),
                            s => format!("for {s}"),
                        }
                    }),
                    cables: [
                        match k.seen.map_or(Signal::Unknown, |s| s.signal) {
                            Signal::Unknown => ("Not known", false),
                            Signal::None => ("No picture", false),
                            Signal::Unusable(_) => ("Bad size", false),
                            Signal::Active { .. } => ("Picture", true),
                        },
                        match self.facts.usb {
                            None => ("Not known", false),
                            Some(Usb::Unplugged) => ("Not connected", false),
                            Some(Usb::Asleep) => ("Asleep", true),
                            Some(Usb::Ready | Usb::Quiet) => ("Connected", true),
                        },
                    ],
                    locks: self.facts.locks.map(|l| [l.num, l.caps, l.scroll]),
                    day: self.diary.day(now, DAY_WIDTH.into()),
                }
            }
            View::Events => Scene::Events {
                rows: self
                    .diary
                    .events
                    .iter()
                    .map(|(t, what)| (short(now.saturating_duration_since(*t)), what.clone()))
                    .collect(),
            },
            View::Power => self.power(now),
        }
    }

    pub fn sheet(&self, now: Instant) -> Sheet {
        let scene = self.scene(now);
        let alone = matches!(scene, Scene::Setup { .. } | Scene::Update { .. });
        Sheet {
            page: (!alone && self.said.is_none()).then(|| self.place_of_view()),
            scene,
        }
    }

    fn computer_is(&self) -> &'static str {
        match self.computer() {
            Computer::Unknown => "Computer",
            Computer::On => "Computer is on",
            Computer::Off => "Computer is off",
            Computer::Blinking => "Computer is asleep",
        }
    }

    fn power(&self, now: Instant) -> Scene {
        let off = self.computer() == Computer::Off;
        let part = |time: Duration, of: Duration| {
            (256 * time.as_millis() / of.as_millis()).min(256) as u16
        };
        let (title, hint, held) = match self.held(now) {
            None => (self.computer_is(), "Hold for 2 seconds", None),
            Some((key, time)) if time < HOLD => (
                "Keep holding",
                "Let go to cancel",
                Some((key == Key::Power, part(time, HOLD), false)),
            ),
            Some((key, _)) if off => ("Let go to press", "", Some((key == Key::Power, 256, false))),
            Some((key, time)) => (
                "Let go to press",
                "Keep holding to force off",
                Some((key == Key::Power, part(time - HOLD, FORCE - HOLD), true)),
            ),
        };
        Scene::Power {
            title,
            hint,
            keys: self.keys(),
            held,
        }
    }

    /// When the picture changes by itself, apart from [`Self::end`]. `None`: not before something happens.
    pub fn next_picture(&self, now: Instant) -> Option<Instant> {
        if self.held(now).is_some() {
            return Some(now + FRAME);
        }
        if self.light(now) != Light::Bright {
            // Only the time that somebody has control goes on.
            let shown = self.light(now) == Light::Dim && self.keeper.control.is_some();
            return shown.then(|| now + Duration::from_secs(10));
        }
        match self.scene(now) {
            Scene::Setup { face, .. }
            | Scene::Main { face, .. }
            | Scene::InUse { face, .. }
            | Scene::Picture {
                face, live: None, ..
            } if matches!(face.mood, Mood::Awake | Mood::Aside) => {
                let t = now.saturating_duration_since(self.start).as_millis() as u64;
                Some(now + still_for(t))
            }
            // What it says about the time becomes old.
            Scene::Events { .. } | Scene::Computer { .. } => Some(now + Duration::from_secs(10)),
            _ => None,
        }
    }
}

/// From here on it is red. The chip slows down at 85 or more.
const HOT: i32 = 75;

fn or_none(address: String) -> String {
    if address.is_empty() {
        "No address".into()
    } else {
        address
    }
}

#[cfg(test)]
mod tests {
    use gluur_core::screen::{Dark, Place, Seen};

    use super::*;
    use crate::Keeper;

    /// If we look only at the times that `still_for` names, we miss nothing.
    #[test]
    fn nothing_moves_while_nobody_looks() {
        let mut t = 0;
        let (mut pictures, mut closed) = (0, false);
        while t < 35_000 {
            let wait = still_for(t).as_millis() as u64;
            let is = moved(t);
            closed |= is.0 >= Face::CLOSED - 2;
            if wait > 50 {
                for between in t..t + wait {
                    assert_eq!(moved(between), is, "{between}");
                }
            }
            t += wait;
            pictures += 1;
        }
        assert!(closed);
        // In 35 s it blinks 7 times and moves its eyes 20 times.
        assert!(pictures < 200, "{pictures}");
        assert_eq!(moved(3900).1, (-9, 4));
        assert_eq!(moved(5500).1, (8, 14));
        assert_eq!(moved(1000), (0, (0, 0)));
    }

    #[test]
    fn the_eyes_are_shut_only_without_a_picture() {
        let picture = Signal::Active {
            width: 1920,
            height: 1080,
            fps: 60,
        };
        for (signal, computer, viewers, mood, title) in [
            (picture, Computer::Off, 0, Mood::Awake, "Ready"),
            (Signal::None, Computer::On, 0, Mood::Asleep, "No picture"),
            (
                Signal::Unknown,
                Computer::Off,
                0,
                Mood::Asleep,
                "No picture",
            ),
            (Signal::Unknown, Computer::On, 0, Mood::Awake, "Ready"),
            (Signal::None, Computer::Off, 1, Mood::Awake, "1 watching"),
        ] {
            let now = Instant::now();
            let mut t = Touched::new(Keeper::new(443, now), (240, 240), now);
            t.place(
                Place {
                    name: String::new(),
                    address: Some([192, 0, 2, 1].into()),
                    v6: false,
                },
                now,
            );
            let seen = Seen {
                setup: Setup::Done,
                signal,
                computer,
                viewers,
                control: None,
                taken: 0,
                dark: Dark::Five,
                keys: Keys::NONE,
                update: None,
                failed: false,
                logins: 0,
                wanted: 0,
            };
            t.seen(seen, true, now);
            let Scene::Main {
                face, title: is, ..
            } = t.scene(now)
            else {
                panic!("another page");
            };
            assert_eq!((face.mood, is.as_str()), (mood, title));
        }
    }
}
