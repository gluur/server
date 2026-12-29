//! Two sizes of each page: for 32 lines, as 64x32, and for 64 lines, as 128x64.
//!
//! Letters are light and the ground is dark, never the other way round: a lit area wears the display, and on a worn one the old picture
//! shows in it.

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
    /// Columns that stay free on both sides, so that the page can move.
    side: i32,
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
                side: 4,
                small: S2,
                names: &[M2, M1, S1],
                signs: &[M3, M2, M1],
            }
        } else {
            Layout {
                large: false,
                top: ((m.height() - 32) / 2).max(0),
                side: 2,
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

    /// A line across the page.
    fn line(&self, m: &mut Mono, y: i32) {
        d::line(m, (self.side, y), (m.width() - 1 - self.side, y), true);
    }

    /// One text on the left and one on the right. They use the whole width if they need it.
    fn both(&self, m: &mut Mono, y: i32, left: &str, right: &str) {
        let (a, b) = (self.small.width(left), self.small.width(right));
        let gap = self.small.width("  ");
        let side = if a + gap + b + 2 * self.side <= m.width() {
            self.side
        } else {
            0
        };
        d::text(m, side, y, self.small, left, true);
        d::text(m, m.width() - side - b, y, self.small, right, true);
    }
}

/// Goes from 0 to `hi`, then to `lo`, and back, one step each time.
fn swing(step: u64, lo: i32, hi: i32) -> i32 {
    let turn = 2 * (hi - lo);
    if turn == 0 {
        return 0;
    }
    let at = (step % turn as u64) as i32;
    if at <= hi {
        at
    } else if at <= 2 * hi - lo {
        2 * hi - at
    } else {
        at - turn
    }
}

/// The same picture a little to the side, as far as nothing of it is lost. After 0 moves it is where it was drawn.
fn moved(m: &Mono, moves: u64, reach: i32) -> Mono {
    let (w, h) = (m.width(), m.height());
    let column = |x: &i32| (0..h).any(|y| m.get(*x, y));
    let row = |y: &i32| (0..w).any(|x| m.get(x, *y));
    let (Some(left), Some(right)) = ((0..w).find(column), (0..w).rfind(column)) else {
        return m.clone();
    };
    let top = (0..h).find(row).unwrap_or(0);
    let bottom = (0..h).rfind(row).unwrap_or(h - 1);
    let x = swing(moves, -left.min(reach), (w - 1 - right).min(reach));
    // More slowly, so that it does not only go along one line.
    let y = swing(moves / 3, -top.min(reach), (h - 1 - bottom).min(reach));
    let mut new = Mono::new(w as u16, h as u16);
    d::stamp(&mut new, x, y, m, true);
    new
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
    if height > width {
        return high(k, width, height, now);
    }
    let mut m = Mono::new(width, height);
    let l = Layout::new(&m);
    match k.page() {
        Page::Setup => setup(&mut m, &l, k),
        Page::Address => address(&mut m, &l, k),
        Page::Status => status(&mut m, &l, k),
        Page::Eyes => eyes(&mut m, &l, k),
        Page::InUse => in_use(&mut m, &l, k, now),
    }
    moved(&m, k.moves(now), 5 * l.side)
}

/// The same for a display that stands on its short side. Everything that it says is there at once, one part below the other.
fn high(k: &Keeper, width: u16, height: u16, now: Instant) -> Mono {
    let mut all = Mono::new(width, height);
    if width < PART.0 {
        numbers(&mut all, k);
        return moved(&all, k.moves(now), 2);
    }
    let part = |draw: &dyn Fn(&mut Mono, &Layout)| {
        let mut m = Mono::new(width, PART.1);
        let l = Layout::new(&m);
        draw(&mut m, &l);
        m
    };
    let parts = match (k.page(), k.control) {
        (Page::Setup, _) => vec![part(&|m, l| setup(m, l, k))],
        (_, Some(_)) => vec![
            part(&|m, l| in_use(m, l, k, now)),
            part(&|m, l| address(m, l, k)),
            part(&|m, l| status(m, l, k)),
        ],
        _ => vec![
            part(&|m, l| eyes(m, l, k)),
            part(&|m, l| address(m, l, k)),
            part(&|m, l| status(m, l, k)),
        ],
    };
    let count = parts.len() as i32;
    let gap = (i32::from(height) - count * i32::from(PART.1)) / (count + 1);
    for (i, p) in parts.iter().enumerate() {
        let y = gap + i as i32 * (i32::from(PART.1) + gap);
        d::stamp(&mut all, 0, y, p, true);
    }
    moved(&all, k.moves(now), 4)
}

/// The smallest page.
const PART: (u16, u16) = (64, 32);

/// On less than that there is room for one number of the address in each line.
fn numbers(m: &mut Mono, k: &Keeper) {
    let address = k.place.as_ref().and_then(|p| p.address);
    let words: Vec<String> = match address {
        Some(a) => a.octets().iter().map(|n| n.to_string()).collect(),
        None if k.place.as_ref().is_some_and(|p| p.v6) => vec!["IPV6".into()],
        None => vec!["NO".into(), "NET".into()],
    };
    let line = m.height() / 4;
    let top = (m.height() - line * words.len() as i32) / 2;
    // All of them have the same letters.
    let longest = words.iter().max_by_key(|w| M2.width(w));
    let longest = longest.map_or("", |w| w.as_str());
    let style = Style::first_that_fits(&[M2, M1, S1], longest, m.width() - 2);
    let above = (line - style.height()) / 2;
    for (i, w) in words.iter().enumerate() {
        d::centered(m, top + line * i as i32 + above + 1, style, w, true);
        if i > 0 && address.is_some() {
            let y = top + line * i as i32 - 1;
            d::line(m, (m.width() / 2 - 2, y), (m.width() / 2 + 1, y), true);
        }
    }
}

fn setup(m: &mut Mono, l: &Layout, k: &Keeper) {
    let mut w = words(k, m);
    if w.name.is_empty() {
        // The address is the only way in, so it gets the best place.
        w.name = std::mem::take(&mut w.address);
    }
    let closed = k.seen.is_some_and(|s| s.setup == Setup::Closed);
    if l.large {
        let (title, hint) = if closed {
            ("Setup is closed", "The page says why:")
        } else {
            ("Not set up yet", "Open in browser:")
        };
        d::centered(m, l.at(0, 3), M1, title, true);
        l.line(m, l.at(0, 14));
        d::centered(m, l.at(0, 19), M1, hint, true);
        fitted(m, l.at(0, 31), l.names, &w.name);
        d::centered(m, l.at(0, 54), M1, &w.address, true);
    } else {
        let title = if closed { "CLOSED" } else { "SET ME UP" };
        d::centered(m, l.at(1, 0), S1, title, true);
        l.line(m, l.at(8, 0));
        fitted(m, l.at(12, 0), l.names, &w.name);
        d::centered(m, l.at(25, 0), S1, &w.address, true);
    }
}

fn address(m: &mut Mono, l: &Layout, k: &Keeper) {
    let w = words(k, m);
    if w.name.is_empty() {
        // The address alone, above the line.
        fitted(m, l.at(7, 14), l.names, &w.address);
        l.line(m, l.at(23, 46));
    } else {
        fitted(m, l.at(1, 3), l.names, &w.name);
        fitted(m, l.at(12, 30), l.names, &w.address);
        l.line(m, l.at(23, 24));
    }
    let Some(s) = &k.seen else { return };
    let y = l.at(27, 53);
    let picture = if s.signal == Signal::None {
        "NO PICTURE"
    } else {
        &w.signal
    };
    let who = match (s.control, s.viewers) {
        (Some(_), _) if l.large => "IN USE".into(),
        (Some(_), _) => "USE".into(),
        (None, 0) if l.large => "IDLE".into(),
        (None, 0) => String::new(),
        (None, n) => format!("{n} VIEW"),
    };
    if s.failed {
        // The page says why.
        d::centered(m, y, l.small, "UPDATE FAILED", true);
        return;
    }
    l.both(m, y, picture, &who);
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
        l.both(m, y, name, value);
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
    let (big, small) = (l.at(5, 12), l.at(22, 41));
    let viewers = k.seen.map_or(0, |s| s.viewers);
    if let Some(since) = k.control {
        in_use_sign(m, l, big);
        let minutes = now.saturating_duration_since(since).as_secs() / 60;
        let text = match (minutes, minutes / 60) {
            (0, _) => "JUST NOW".into(),
            (n, 0) => format!("FOR {n} MIN"),
            (_, 1) => "FOR 1 HOUR".into(),
            (_, n) => format!("FOR {n} HOURS"),
        };
        d::centered(m, small, l.small, &text, true);
    } else if viewers > 0 {
        fitted(m, big, l.signs, &format!("{viewers} live"));
        d::centered(m, small, l.small, "WATCHING ONLY", true);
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

/// Large letters in a thin frame. No other page has one, so this one is easy to tell from far away.
fn in_use_sign(m: &mut Mono, l: &Layout, y: i32) {
    let (width, height) = (m.width() - 2 * l.side, l.at(32, 64) - l.top - 2 * l.side);
    let top = l.top + l.side;
    if l.large {
        fitted(m, y, l.signs, "IN USE");
        d::frame(m, Rect::new(l.side, top, width, height), true);
        return;
    }
    // There is no room for the sides of the frame, and only for a narrow gap between the words.
    let (style, gap) = (l.signs[0], 5);
    let (a, b) = (style.width("IN"), style.width("USE"));
    let x = (m.width() - a - gap - b) / 2;
    d::text(m, x, y, style, "IN", true);
    d::text(m, x + a + gap, y, style, "USE", true);
    // As wide as the words, so that there is more room to move.
    for y in [top, top + height - 1] {
        d::line(m, (x, y), (m.width() - 1 - x, y), true);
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
    /// A display on its short side: all of the address must be there.
    #[test]
    fn high_pages_have_the_address_and_fit() {
        let now = Instant::now();
        let folder = std::env::var_os("GLUUR_PICTURES").map(std::path::PathBuf::from);
        for (name, k) in each_page(now) {
            for (w, h) in [(64, 128), (32, 64)] {
                let m = draw(&k, w, h, now);
                assert_eq!((m.width(), m.height()), (w.into(), h.into()));
                let lit = (0..m.height()).flat_map(|y| (0..m.width()).map(move |x| (x, y)));
                assert!(lit.filter(|(x, y)| m.get(*x, *y)).count() > 20, "{name}");
                if let Some(f) = &folder {
                    let name = name.replace(['/', ' '], "-");
                    std::fs::write(f.join(format!("high-{w}-{name}.png")), m.to_png(4)).unwrap();
                }
            }
        }
    }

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
        let is = |x, y| (0..h).all(|j| (0..w).all(|i| m.get(x + i, y + j) == t.get(i, j)));
        (0..=m.height() - h).any(|y| (0..=m.width() - w).any(|x| is(x, y)))
    }

    /// Each page in each state, with its name.
    fn each_page(now: Instant) -> Vec<(String, Keeper)> {
        let mut all = Vec::new();
        for (state, seen) in ["free", "watched", "used", "off"].into_iter().zip(states()) {
            for (what, setup) in [("setup", Setup::Open), ("closed", Setup::Closed)] {
                let seen = Seen { setup, ..seen };
                let k = keeper(Some(seen), place("192.0.2.134"), 0, now);
                all.push((format!("{what}-{state}"), k));
            }
            for (presses, what) in ["address", "status", "eyes", "in-use"].iter().enumerate() {
                let k = keeper(Some(seen), place("192.0.2.134"), presses, now);
                all.push((format!("{what}-{state}"), k));
                // As long as an address can be, and with a port.
                let long = with_port(8443, Some(seen), place("192.168.100.200"), presses, now);
                all.push((format!("{what}-{state}-long"), long));
            }
        }
        let failed = Seen {
            failed: true,
            ..states()[0]
        };
        let k = keeper(Some(failed), place("192.0.2.134"), 0, now);
        all.push(("address-failed".into(), k));
        all
    }

    #[test]
    fn a_failed_update_stands_on_the_first_page() {
        let now = Instant::now();
        let failed = Seen {
            failed: true,
            ..nothing()
        };
        let k = keeper(Some(failed), place("10.0.0.1"), 0, now);
        assert!(has(&draw(&k, 64, 32, now), S1, "UPDATE FAILED"));
        assert!(has(&draw(&k, 128, 64, now), S2, "UPDATE FAILED"));
    }

    #[test]
    fn no_page_is_mostly_lit_and_nothing_stays_at_its_place() {
        let now = Instant::now();
        // Twelve hours.
        const COUNT: u32 = 360;
        let mut bad = Vec::new();
        for (w, h) in [(64u16, 32u16), (128, 64), (128, 32), (64, 48)] {
            for (name, k) in each_page(now) {
                let lit = |m: &Mono| {
                    let all = (0..h.into()).flat_map(|y| (0..w.into()).map(move |x| (x, y)));
                    all.filter(|(x, y)| m.get(*x, *y)).collect::<Vec<_>>()
                };
                let first = draw(&k, w, h, now);
                let pixels = lit(&first).len();
                assert!(
                    pixels * 3 < usize::from(w) * usize::from(h),
                    "{name} {first:?}"
                );
                let mut times = std::collections::HashMap::new();
                for n in 0..COUNT {
                    let later = n * crate::keeper::MOVES;
                    // So that the text stays the same.
                    let mut k = k.clone();
                    k.control = k.control.map(|c| c + later);
                    let m = draw(&k, w, h, now + later);
                    let lit = lit(&m);
                    assert_eq!(lit.len(), pixels, "{name} loses something: {m:?}");
                    for p in lit {
                        *times.entry(p).or_insert(0u32) += 1;
                    }
                }
                let most = times.values().max().unwrap() * 100 / COUNT;
                println!("{w}x{h} {name}: {pixels} pixels, at most {most} %");
                if most > 80 {
                    bad.push(format!("{name} at {w}x{h}: {most} %"));
                }
                if let Some(folder) = std::env::var_os("GLUUR_PAGES") {
                    let file = std::path::Path::new(&folder).join(format!("{w}x{h}-{name}.png"));
                    std::fs::write(file, first.to_png(if w > 64 { 4 } else { 8 })).unwrap();
                }
            }
        }
        assert!(bad.is_empty(), "{bad:?}");
    }

    #[test]
    fn it_swings_through_all_places() {
        for (lo, hi) in [(0, 0), (-1, 0), (0, 2), (-2, 2), (-3, 1)] {
            let all: Vec<_> = (0..40).map(|n| swing(n, lo, hi)).collect();
            assert_eq!(all[0], 0);
            assert!(
                all.windows(2)
                    .all(|w| (w[0] - w[1]).abs() == i32::from(lo < hi))
            );
            assert_eq!((all.iter().min(), all.iter().max()), (Some(&lo), Some(&hi)));
        }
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
