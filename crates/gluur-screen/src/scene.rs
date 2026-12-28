use std::time::{Duration, Instant};

use gluur_core::power::{Computer, Press};
use gluur_core::screen::{Keys, Setup};
use gluur_core::video::Signal;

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
    Details {
        lit: bool,
        name: String,
        rows: [(&'static str, String); 4],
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

fn picture(signal: Signal) -> String {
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
                let or = |a: String, b: String| if a.is_empty() { b } else { a };
                Scene::Main {
                    face: face(if lit { Mood::Awake } else { Mood::Asleep }),
                    lit,
                    title: match (viewers, k.seen) {
                        (_, None) => "Starting".into(),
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
            View::Details => Scene::Details {
                lit,
                name: if name.is_empty() {
                    "Details".into()
                } else {
                    name
                },
                rows: [
                    (
                        "Computer",
                        match self.computer() {
                            Computer::Unknown => "?",
                            Computer::On => "On",
                            Computer::Off => "Off",
                            Computer::Blinking => "Asleep",
                        }
                        .into(),
                    ),
                    (
                        "Picture",
                        picture(k.seen.map_or(Signal::Unknown, |s| s.signal)),
                    ),
                    ("Watching", viewers.to_string()),
                    (
                        "Address",
                        if address.is_empty() {
                            "None".into()
                        } else {
                            address
                        },
                    ),
                ],
            },
            View::Power => self.power(now),
        }
    }

    fn power(&self, now: Instant) -> Scene {
        let off = self.computer() == Computer::Off;
        let part = |time: Duration, of: Duration| {
            (256 * time.as_millis() / of.as_millis()).min(256) as u16
        };
        let (title, hint, held) = match self.held(now) {
            None => {
                let title = match self.computer() {
                    Computer::Unknown => "Computer",
                    Computer::On => "Computer is on",
                    Computer::Off => "Computer is off",
                    Computer::Blinking => "Computer is asleep",
                };
                (title, "Hold for 2 seconds", None)
            }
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
            Scene::Setup { face, .. } | Scene::Main { face, .. } | Scene::InUse { face, .. }
                if matches!(face.mood, Mood::Awake | Mood::Aside) =>
            {
                let t = now.saturating_duration_since(self.start).as_millis() as u64;
                Some(now + still_for(t))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
