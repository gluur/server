//! Two sizes of each page: for 32 lines, as 64x32, and for 64 lines, as 128x64.

use std::time::Instant;

use gluur_core::power::Computer;
use gluur_core::screen::Setup;
use gluur_core::video::Signal;
use tiny_screen::{Canvas, MEDIUM, Mono, Rect, SMALL, Style, draw as d};

use crate::{Keeper, Page};

const S1: Style = Style::new(&SMALL);
const S2: Style = S1.times(2);
const M1: Style = Style::new(&MEDIUM);
const M2: Style = M1.times(2);
const M3: Style = M1.times(3);

/// Everything that depends on the size.
struct Layout {
    large: bool,
    /// Lines that are left over at the top.
    top: i32,
    small: Style,
    names: &'static [Style],
    signs: &'static [Style],
}

impl Layout {
    fn new(m: &Mono) -> Self {
        // A wide screen has room for the larger letters, but only with enough lines.
        if m.height() >= 64 && m.width() >= 128 {
            Layout {
                large: true,
                top: (m.height() - 64) / 2,
                small: S2,
                names: &[M2, M1, S1],
                signs: &[M3, M2, M1],
            }
        } else {
            Layout {
                large: false,
                top: ((m.height() - 32) / 2).max(0),
                small: S1,
                names: &[M1, S1],
                signs: &[M2, M1],
            }
        }
    }

    /// A position on the small and on the large page.
    fn at(&self, small: i32, large: i32) -> i32 {
        self.top + if self.large { large } else { small }
    }
}

/// Text in the middle, as large as it can be, and in the middle of the room that the largest letters would need.
fn fitted(m: &mut Mono, y: i32, styles: &[Style], text: &str) {
    let style = Style::first_that_fits(styles, text, m.width());
    let y = y + (styles[0].height() - style.height()) / 2;
    d::centered(m, y, style, text, true);
}

struct Words {
    /// Empty if the device has none in the network.
    name: String,
    /// With the port, if there is room.
    address: String,
    short_address: String,
    signal: String,
}

fn words(k: &Keeper, m: &Mono) -> Words {
    let mut w = Words {
        name: String::new(),
        address: String::new(),
        short_address: "?".into(),
        signal: match k.seen.map(|s| s.signal) {
            None | Some(Signal::Unknown) => String::new(),
            Some(Signal::None) => "NONE".into(),
            // Which size that is, stands in the page.
            Some(Signal::Unusable(_)) => "BAD SIZE".into(),
            Some(Signal::Active { width, height, fps }) => {
                // The usual names are only for the usual shape.
                if u32::from(width) * 9 == u32::from(height) * 16 {
                    format!("{height}P{fps}")
                } else {
                    format!("{width}X{height}")
                }
            }
        },
    };
    if let Some(p) = &k.place {
        let with_port = |text: &str| match k.port {
            Some(port) if S1.width(&format!("{text}:{port}")) <= m.width() => {
                format!("{text}:{port}")
            }
            _ => text.to_owned(),
        };
        if !p.name.is_empty() {
            w.name = with_port(&p.name);
        }
        (w.address, w.short_address) = match p.address {
            Some(a) => (with_port(&a.to_string()), a.to_string()),
            // Too long for the screen, but without a name something has to stand there.
            None if p.v6 && p.name.is_empty() => ("IPV6 ONLY".into(), "IPV6".into()),
            None if p.v6 => (String::new(), "IPV6".into()),
            None => ("NO NETWORK".into(), "NONE".into()),
        };
    }
    w
}

/// What the keeper wants to show now, for a display of this size.
pub fn draw(k: &Keeper, width: u16, height: u16, now: Instant) -> Mono {
    let mut m = Mono::new(width, height);
    let l = Layout::new(&m);
    match k.page() {
        Page::Setup => setup(&mut m, &l, k),
        Page::Address => address(&mut m, &l, k),
        Page::Status => status(&mut m, &l, k),
        Page::Eyes => eyes(&mut m, &l, k),
        Page::InUse => in_use(&mut m, &l, k, now),
    }
    m
}

fn setup(m: &mut Mono, l: &Layout, k: &Keeper) {
    let mut w = words(k, m);
    if w.name.is_empty() {
        // The address is the only way in, so it gets the best place.
        w.name = std::mem::take(&mut w.address);
    }
    let closed = k.seen.is_some_and(|s| s.setup == Setup::Closed);
    let width = m.width();
    if l.large {
        let (title, hint) = if closed {
            ("Setup is closed", "See gluur.toml, or:")
        } else {
            ("Not set up yet", "Open in browser:")
        };
        d::centered(m, l.at(0, 4), M1, title, true);
        m.invert(Rect::new(0, l.top, width, 15));
        d::centered(m, l.at(0, 19), M1, hint, true);
        fitted(m, l.at(0, 31), l.names, &w.name);
        d::centered(m, l.at(0, 54), M1, &w.address, true);
    } else {
        let title = if closed { "CHECK CARD" } else { "SET ME UP" };
        d::centered(m, l.at(2, 0), S1, title, true);
        m.invert(Rect::new(0, l.top, width, 9));
        fitted(m, l.at(12, 0), l.names, &w.name);
        d::centered(m, l.at(25, 0), S1, &w.address, true);
    }
}

fn address(m: &mut Mono, l: &Layout, k: &Keeper) {
    let w = words(k, m);
    let line = l.at(23, 24);
    if w.name.is_empty() {
        // The address alone, above the line.
        fitted(m, l.at(7, 14), l.names, &w.address);
        let line = l.at(23, 46);
        d::line(m, (0, line), (m.width() - 1, line), true);
    } else {
        fitted(m, l.at(1, 3), l.names, &w.name);
        fitted(m, l.at(12, 30), l.names, &w.address);
        d::line(m, (0, line), (m.width() - 1, line), true);
    }
    let Some(s) = &k.seen else { return };
    let y = l.at(27, 53);
    let picture = if s.signal == Signal::None {
        "NO PICTURE"
    } else {
        &w.signal
    };
    d::text(m, 0, y, l.small, picture, true);
    let who = match (s.control, s.viewers) {
        (Some(_), _) if l.large => "IN USE".into(),
        (Some(_), _) => "USE".into(),
        (None, 0) if l.large => "IDLE".into(),
        (None, 0) => String::new(),
        (None, n) => format!("{n} VIEW"),
    };
    d::right(m, y, l.small, &who, true);
}

fn status(m: &mut Mono, l: &Layout, k: &Keeper) {
    let w = words(k, m);
    let computer = match k.seen.map(|s| s.computer) {
        None | Some(Computer::Unknown) => "?",
        Some(Computer::On) => "ON",
        Some(Computer::Off) => "OFF",
        Some(Computer::Blinking) => "SLEEP",
    };
    let signal = if w.signal.is_empty() { "?" } else { &w.signal };
    let viewers = k.seen.map_or("?".into(), |s| s.viewers.to_string());
    let rows = [
        ("PC", computer),
        ("HDMI", signal),
        ("VIEWERS", &viewers),
        ("IP", &w.short_address),
    ];
    for (i, (name, value)) in rows.into_iter().enumerate() {
        let y = l.at(1 + 8 * i as i32, 3 + 16 * i as i32);
        d::text(m, 0, y, l.small, name, true);
        d::right(m, y, l.small, value, true);
    }
}

fn eyes(m: &mut Mono, l: &Layout, k: &Keeper) {
    let (viewers, used) = k
        .seen
        .map_or((0, false), |s| (s.viewers, s.control.is_some()));
    let eye = if l.large {
        &crate::eyes::LARGE
    } else {
        &crate::eyes::SMALL
    };
    let open = viewers > 0 || used;
    let left = (m.width() - 2 * eye.width - eye.gap) / 2;
    for x in [left, left + eye.width + eye.gap] {
        let mut part = |(y, art): (i32, &[&str]), lower: i32| {
            d::stamp(m, x, l.top + y + lower, &Mono::from_art(art), true);
        };
        part(eye.u, 0);
        if !open {
            // Relaxed eyebrows, a little lower.
            part(eye.brow, l.at(1, 2) - l.top);
            part(eye.lid, 0);
            continue;
        }
        part(eye.brow, 0);
        let (px, py, w, h) = eye.pupil;
        let px = px + if used { eye.aside } else { 0 };
        d::ellipse(m, Rect::new(x + px, l.top + py, w, h), true);
    }
    let text = match (used, viewers) {
        (true, _) => "IN CONTROL".into(),
        (_, 0) => words(k, m).short_address,
        (_, n) => format!("{n} WATCHING"),
    };
    d::centered(m, l.at(26, 52), l.small, &text, true);
}

fn in_use(m: &mut Mono, l: &Layout, k: &Keeper, now: Instant) {
    let (big, small) = (l.at(5, 13), l.at(25, 46));
    let viewers = k.seen.map_or(0, |s| s.viewers);
    let area = m.area();
    if let Some(since) = k.control {
        fitted(m, big, l.signs, "IN USE");
        let minutes = now.saturating_duration_since(since).as_secs() / 60;
        let text = match (minutes, minutes / 60) {
            (0, _) => "JUST NOW".into(),
            (n, 0) => format!("FOR {n} MIN"),
            (_, 1) => "FOR 1 HOUR".into(),
            (_, n) => format!("FOR {n} HOURS"),
        };
        d::centered(m, small, l.small, &text, true);
        m.invert(area);
    } else if viewers > 0 {
        fitted(m, big, l.signs, &format!("{viewers} live"));
        d::centered(m, small, l.small, "WATCHING ONLY", true);
        d::frame(m, area, true);
    } else {
        fitted(m, big, l.signs, "Free");
        let text = if l.large {
            "NOBODY WATCHING"
        } else {
            "NOBODY HERE"
        };
        d::centered(m, small, l.small, text, true);
    }
}

/// For a test by a person: a frame around all pixels, and a sign of two letters as large as possible. Choose letters that look different
/// when they are turned or mirrored.
pub fn check(width: u16, height: u16, text: &str) -> Mono {
    let mut m = Mono::new(width, height);
    let area = m.area();
    d::frame(&mut m, area, true);
    let sign = (1..=16)
        .map(|n| M1.times(n))
        .take_while(|s| s.height() + 6 <= area.height && s.width(text) + 6 <= area.width)
        .last();
    let sign = sign.unwrap_or(M1);
    d::centered(&mut m, (area.height - sign.height()) / 2, sign, text, true);
    m
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keeper::tests::nothing;
    use gluur_core::screen::{Place, Seen};
    use std::time::Duration;

    fn active(width: u16, height: u16) -> Signal {
        Signal::Active {
            width,
            height,
            fps: 60,
        }
    }

    fn keeper(seen: Option<Seen>, place: Place, presses: usize, now: Instant) -> Keeper {
        with_port(443, seen, place, presses, now)
    }

    fn with_port(
        port: u16,
        seen: Option<Seen>,
        place: Place,
        presses: usize,
        now: Instant,
    ) -> Keeper {
        let mut k = Keeper::new(port, now);
        k.place(place, now);
        if let Some(s) = seen {
            k.seen(s, true, now);
        }
        for _ in 0..presses {
            k.press(now);
        }
        k
    }

    fn place(address: &str) -> Place {
        Place {
            name: "gluur.local".into(),
            address: address.parse().ok(),
            v6: false,
        }
    }

    /// The four states of the drawings that the owner chose from.
    fn states() -> [Seen; 4] {
        let on = Seen {
            signal: active(1920, 1080),
            computer: Computer::On,
            ..nothing()
        };
        [
            on,
            Seen { viewers: 2, ..on },
            Seen {
                viewers: 2,
                control: Some(300),
                ..on
            },
            Seen {
                computer: Computer::Off,
                ..nothing()
            },
        ]
    }

    /// Everything as one picture, for a person: `GLUUR_PAGES=/tmp cargo test -p gluur-screen`.
    #[test]
    fn all_pages_as_a_picture() {
        let now = Instant::now();
        for (w, h) in [(64u16, 32u16), (128, 64), (128, 32), (64, 48)] {
            let (gap_x, gap_y) = (i32::from(w) + 3, i32::from(h) + 3);
            let mut all = Mono::new(4 * (w + 3), 5 * (h + 3));
            let area = all.area();
            all.fill(area, true);
            for (i, state) in states().into_iter().enumerate() {
                for row in 0..5usize {
                    let setup = if row > 0 { Setup::Done } else { Setup::Open };
                    let seen = Seen { setup, ..state };
                    let k = keeper(Some(seen), place("192.0.2.134"), row.saturating_sub(1), now);
                    let m = draw(&k, w, h, now);
                    assert!((0..h.into()).any(|y| (0..w.into()).any(|x| m.get(x, y))));
                    let (x, y) = (i as i32 * gap_x, row as i32 * gap_y);
                    all.fill(Rect::new(x, y, w.into(), h.into()), false);
                    d::stamp(&mut all, x, y, &m, true);
                }
            }
            if let Some(folder) = std::env::var_os("GLUUR_PAGES") {
                let file = std::path::Path::new(&folder).join(format!("pages-{w}x{h}.png"));
                std::fs::write(file, all.to_png(if w > 64 { 2 } else { 4 })).unwrap();
            }
        }
    }

    /// The pixels of text at a place, to look for it on a page.
    fn has(m: &Mono, style: Style, text: &str) -> bool {
        let (w, h) = (style.width(text), style.height());
        let mut t = Mono::new(w as u16, h as u16);
        d::text(&mut t, 0, 0, style, text, true);
        let is = |x, y, dark: bool| {
            (0..h).all(|j| (0..w).all(|i| m.get(x + i, y + j) != (t.get(i, j) == dark)))
        };
        (0..=m.height() - h).any(|y| (0..=m.width() - w).any(|x| is(x, y, false) || is(x, y, true)))
    }

    #[test]
    fn long_names_and_addresses_fit_on_64_pixels() {
        let now = Instant::now();
        let long = Place {
            name: "gluur-12.local".into(),
            ..place("192.168.100.200")
        };
        for (presses, seen) in [(0, None), (1, None), (2, Some(nothing()))] {
            let m = draw(
                &with_port(8443, seen, long.clone(), presses, now),
                64,
                32,
                now,
            );
            assert!(has(&m, S1, "192.168.100.200"), "{m:?}");
        }
        let m = draw(&with_port(8443, None, long.clone(), 0, now), 64, 32, now);
        assert!(has(&m, M1, "gluur-12.local"), "{m:?}");
        // A name that is too long loses both ends, and nothing breaks.
        let longer = Place {
            name: "a-very-long-name-for-a-small-device.example.com".into(),
            ..long.clone()
        };
        draw(&with_port(8443, None, longer, 0, now), 64, 32, now);
        let m = draw(&with_port(8443, None, long, 0, now), 128, 64, now);
        assert!(has(&m, M1, "gluur-12.local:8443"), "{m:?}");
        assert!(has(&m, M1, "192.168.100.200:8443"), "{m:?}");
    }

    #[test]
    fn without_a_network_it_says_so() {
        let now = Instant::now();
        let m = draw(&keeper(None, place(""), 0, now), 64, 32, now);
        assert!(has(&m, M1, "NO NETWORK"), "{m:?}");
        let v6 = Place {
            v6: true,
            ..place("")
        };
        let m = draw(&keeper(None, v6.clone(), 0, now), 64, 32, now);
        assert!(!has(&m, M1, "NO NETWORK") && has(&m, M1, "gluur.local"));
        let m = draw(&keeper(None, v6, 1, now), 64, 32, now);
        assert!(has(&m, S1, "IPV6"));
        // Before the web role has said something, nothing is claimed.
        let m = draw(&keeper(None, place("10.0.0.1"), 0, now), 64, 32, now);
        assert!(!has(&m, S1, "NO PICTURE"));
    }

    #[test]
    fn without_a_name_the_address_stands_alone() {
        let now = Instant::now();
        let unnamed = |address| Place {
            name: String::new(),
            ..place(address)
        };
        let large = |m: &Mono, text| has(m, M1, text) || has(m, M2, text);
        for (w, h) in [(64, 32), (128, 64), (128, 32), (64, 48)] {
            // The setup and the first page.
            for seen in [None, Some(nothing())] {
                let v6 = Place {
                    v6: true,
                    ..unnamed("")
                };
                for (place, text) in [
                    (unnamed("10.0.0.1"), "10.0.0.1"),
                    (unnamed(""), "NO NETWORK"),
                    (v6, "IPV6 ONLY"),
                ] {
                    let m = draw(&keeper(seen, place, 0, now), w, h, now);
                    assert!(large(&m, text), "{text} {m:?}");
                }
            }
        }
        let long = unnamed("192.168.100.200");
        let m = draw(&with_port(8443, None, long.clone(), 0, now), 128, 64, now);
        assert!(has(&m, M1, "192.168.100.200:8443"), "{m:?}");
        let m = draw(&with_port(8443, None, long, 0, now), 64, 32, now);
        assert!(has(&m, S1, "192.168.100.200"), "{m:?}");
        // As a picture for a person, like all pages.
        if let Some(folder) = std::env::var_os("GLUUR_PAGES") {
            for (w, h) in [(64, 32), (128, 64)] {
                for (what, seen) in [("setup", Setup::Open), ("address", Setup::Done)] {
                    let seen = Seen {
                        setup: seen,
                        ..states()[1]
                    };
                    let m = draw(
                        &keeper(Some(seen), unnamed("192.0.2.134"), 0, now),
                        w,
                        h,
                        now,
                    );
                    let file = format!("unnamed-{what}-{w}.png");
                    std::fs::write(std::path::Path::new(&folder).join(file), m.to_png(4)).unwrap();
                }
            }
        }
    }

    #[test]
    fn in_use_says_for_how_long() {
        let now = Instant::now();
        for (seconds, text) in [
            (0, "JUST NOW"),
            (119, "FOR 1 MIN"),
            (3599, "FOR 59 MIN"),
            (3600, "FOR 1 HOUR"),
            (86_400, "FOR 24 HOURS"),
        ] {
            let seen = Seen {
                control: Some(0),
                ..nothing()
            };
            let k = keeper(Some(seen), place("10.0.0.1"), 3, now);
            let m = draw(&k, 64, 32, now + Duration::from_secs(seconds));
            assert!(has(&m, S1, text), "{text} {m:?}");
        }
    }

    #[test]
    fn sizes_have_the_usual_names() {
        let now = Instant::now();
        for (signal, text) in [
            (active(1280, 720), "720P60"),
            (active(1024, 768), "1024X768"),
            (active(1920, 1200), "1920X1200"),
            (Signal::None, "NONE"),
            (Signal::Unusable(None.into()), "BAD SIZE"),
        ] {
            let seen = Seen {
                signal,
                ..nothing()
            };
            let m = draw(&keeper(Some(seen), place("10.0.0.1"), 1, now), 64, 32, now);
            assert!(has(&m, S1, text), "{text} {m:?}");
        }
    }

    #[test]
    fn the_picture_for_a_person_has_all_four_sides() {
        let m = check(64, 32, "F4");
        for (x, y) in [(0, 0), (63, 0), (0, 31), (63, 31), (30, 0), (0, 15)] {
            assert!(m.get(x, y));
        }
        assert!(has(&m, M1.times(3), "F4"));
        assert!(has(&check(128, 64, "F0"), M1.times(8), "F0"));
    }
}
