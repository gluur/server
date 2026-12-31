//! The pages for a screen with colours: 240 lines, and 240 or 280 columns.

use tiny_screen::smooth::{Align, BOLD, Face as Letters, REGULAR, Shape, disc, fill, stroke};
use tiny_screen::{Canvas, Colors, Qr, Rect, Rgb};

use crate::Scene;
use crate::diary::POINTS;
use crate::scene::{DAY_WIDTH, Face, Mood, Sheet};
use crate::touched::{Key, key_areas};

const INK: Rgb = Rgb(0x16, 0x18, 0x1d);
const YELLOW: Rgb = Rgb(0xff, 0xcf, 0x33);
const WHITE: Rgb = Rgb(255, 255, 255);
const GREY: Rgb = Rgb(0xa9, 0xaf, 0xbb);
const RED: Rgb = Rgb(0xff, 0x9d, 0x94);
const LINE: Rgb = Rgb(0x35, 0x3a, 0x44);
const LINE_ON_YELLOW: Rgb = Rgb(0xc9, 0x9b, 0x10);
const GREEN: Rgb = Rgb(0x5d, 0xca, 0xa5);
/// Below a line of a graph.
const SHADE: Rgb = Rgb(0x57, 0x4a, 0x1c);
const DARK_ON_YELLOW: Rgb = Rgb(0x57, 0x44, 0x08);
/// Behind a key that does nothing.
const EMPTY: Rgb = Rgb(0x1f, 0x22, 0x29);
const FAINT: Rgb = Rgb(0x5b, 0x62, 0x70);

/// Nobody can read less than this from a distance. A longer text loses its end.
const SMALLEST: f32 = 13.;

/// The glass with this many columns has round corners.
const ROUND: i32 = 280;
/// How round, seen on a JetKVM with a drawing of circles.
const CORNER: f32 = 44.;

/// How far from the sides something stays that is so near to the upper or lower edge.
fn side(width: i32, near: f32) -> f32 {
    if width != ROUND {
        return 12.;
    }
    let up = (CORNER - near).clamp(0., CORNER);
    let cut = CORNER - (CORNER * CORNER - up * up).sqrt();
    (cut + 4.).max(12.)
}

/// Text that becomes smaller until it fits.
struct Pen<'a> {
    c: &'a mut Colors,
}

impl Pen<'_> {
    fn text(
        &mut self,
        (letters, size, color): (&Letters, f32, Rgb),
        at: (f32, f32),
        align: Align,
        text: &str,
        room: f32,
    ) {
        let fits = |size: f32, text: &str| letters.width(size, text) <= room;
        let mut size = if fits(size, text) {
            size
        } else {
            size * room / letters.width(size, text)
        };
        let mut text = text.to_owned();
        if size < SMALLEST {
            size = SMALLEST;
            while text.pop().is_some() && !fits(size, &format!("{text}...")) {}
            text += "...";
        }
        letters.draw(self.c, at, size, align, color, &text);
    }

    fn middle(&mut self, letters: &Letters, y: f32, size: f32, color: Rgb, text: &str) {
        let w = self.c.width() as f32;
        let near = (LINES as f32 - y).min(y - size * 0.75);
        self.text(
            (letters, size, color),
            (w / 2., y),
            Align::Middle,
            text,
            w - 2. * side(self.c.width(), near),
        );
    }
}

/// `(x, y)` is the middle of the face.
fn face(c: &mut Colors, f: Face, (x, y): (f32, f32), scale: f32, line: Rgb, skin: Rgb) {
    let place = |s: Shape| s.placed(x, y - 45. * scale, scale);
    let eye = |x: f32| {
        Shape::new()
            .to(x - 50., 14.)
            .arc(x, 96., 50., 2., 0.)
            .line(x + 50., 14.)
    };
    let shut = f.mood == Mood::Asleep;
    for side in [-62., 62.] {
        let open = if shut { skin } else { WHITE };
        fill(c, &place(eye(side)), open);
        if !shut {
            let (dx, dy) = match f.mood {
                Mood::Aside => (11., 0.),
                Mood::Worried | Mood::Down => (0., 26.),
                _ => (0., 0.),
            };
            let (dx, dy) = (dx + f32::from(f.look.0), dy + f32::from(f.look.1));
            let (px, py) = (side + dx, 50. + dy - 45.);
            disc(c, x + px * scale, y + py * scale, 27. * scale, INK);
        }
        if f.lids > 0 && !shut {
            // The lid comes from above and has the round end of the eye.
            let down = f32::from(f.lids) / f32::from(Face::CLOSED);
            let bottom = 14. + 82. * down;
            let lid = Shape::new()
                .to(side - 50., 14.)
                .line(side - 50., bottom)
                .curve(side, bottom + 100. * down, side + 50., bottom)
                .line(side + 50., 14.);
            fill(c, &place(lid), skin);
        }
        stroke(c, &place(eye(side)), 20. * scale, line);
        // From the inside to the outside, for the right eye.
        let (a, b, e) = match f.mood {
            Mood::Asleep => ((37., -20.), (68., -39.), (95., -18.)),
            Mood::Worried => ((34., -44.), (62., -42.), (94., -20.)),
            _ => ((37., -36.), (68., -55.), (95., -34.)),
        };
        let m = side.signum();
        let brow = Shape::new()
            .to(m * a.0, a.1)
            .curve(m * b.0, b.1, m * e.0, e.1);
        stroke(c, &place(brow), 19. * scale, line);
    }
}

fn all(c: &mut Colors, color: Rgb) {
    c.fill(c.area(), color);
}

/// Draws it.
pub fn paint(scene: &Scene, width: u16, height: u16) -> Colors {
    let mut c = Colors::new(width, height);
    let (w, narrow) = (f32::from(width), width < 260);
    match scene {
        Scene::Setup {
            face: f,
            title,
            code,
            lines,
        } => {
            all(&mut c, YELLOW);
            // The widest one leaves room for the face.
            let code = code.as_deref().and_then(Qr::new);
            let mut left = w;
            if let Some(q) = &code {
                let most = if narrow { 115 } else { 138 };
                let step = most / (q.side() + 2);
                let side = step * (q.side() + 2);
                let corner = if i32::from(width) == ROUND { 6 } else { 0 };
                let (x, top) = (i32::from(width) - side - 14 - corner, 12 + corner);
                left = x as f32;
                let (x0, y0, s) = (x as f32, top as f32, side as f32);
                fill(&mut c, &Shape::rounded(x0, y0, s, s, 8.), WHITE);
                for y in 0..q.side() {
                    for i in 0..q.side() {
                        if q.is_dark(i, y) {
                            let at =
                                Rect::new(x + (i + 1) * step, top + (y + 1) * step, step, step);
                            c.fill(at, INK);
                        }
                    }
                }
            }
            let (y, scale, at, size) = match (code.is_some(), narrow) {
                (true, true) => (58., 0.36, 122., 19.),
                (true, false) => (64., 0.44, 146., 23.),
                (false, _) => (64., 0.46, 144., 27.),
            };
            face(&mut c, *f, (left / 2., y), scale, INK, YELLOW);
            let mut p = Pen { c: &mut c };
            let middle = (left / 2., at);
            p.text((&BOLD, size, INK), middle, Align::Middle, title, left - 16.);
            p.middle(&BOLD, 185., 32., INK, &lines[0]);
            p.middle(&BOLD, 220., 25., INK, &lines[1]);
        }
        Scene::Main {
            face: f,
            lit,
            title,
            problem,
            text,
        } => {
            let (skin, line) = if *lit { (YELLOW, INK) } else { (INK, YELLOW) };
            all(&mut c, skin);
            face(&mut c, *f, (w / 2., 76.), 0.6, line, skin);
            let mut p = Pen { c: &mut c };
            p.middle(&BOLD, 182., 30., if *problem { RED } else { line }, title);
            let letters = if *lit { &BOLD } else { &REGULAR };
            let size = if *problem { 22. } else { 24. };
            p.middle(letters, 216., size, if *lit { INK } else { WHITE }, text);
        }
        Scene::InUse { face: f, time } => {
            all(&mut c, YELLOW);
            face(&mut c, *f, (w / 2., 76.), 0.6, INK, YELLOW);
            c.fill(Rect::new(0, 164, width.into(), 76), INK);
            let mut p = Pen { c: &mut c };
            p.middle(&BOLD, 199., 30., YELLOW, "In use");
            p.middle(&REGULAR, 225., 19., WHITE, time);
        }
        Scene::Vitals {
            hot,
            temperature,
            memory,
            up,
            busy,
        } => {
            all(&mut c, INK);
            // Three quarters of a circle, from 20 to 100 degrees.
            let (x, y, from) = (w * 0.31, 84., 1.5);
            let gauge = |part: f32| Shape::new().arc(x, y, 58., from, from + 3. * part);
            stroke(&mut c, &gauge(1.), 12., LINE);
            if let Some(t) = temperature {
                let part = (*t as f32 - 20.) / 80.;
                let color = if *hot { RED } else { YELLOW };
                stroke(&mut c, &gauge(part.clamp(0.02, 1.)), 12., color);
            }
            let mut p = Pen { c: &mut c };
            let t = temperature.map_or("?".into(), |t| t.to_string());
            let color = if *hot { RED } else { YELLOW };
            p.text((&BOLD, 46., color), (x, 101.), Align::Middle, &t, 90.);
            if temperature.is_some() {
                // The letters have no sign for degrees.
                let right = x + BOLD.width(46., &t) / 2. + 7.;
                stroke(p.c, &Shape::new().arc(right, 73., 5., 0., 4.), 3., color);
            }
            let (left, room) = (w * 0.64, w * 0.36 - 10.);
            let label = (&REGULAR, 16., GREY);
            let value = (&BOLD, 22., WHITE);
            p.text(label, (left, 36.), Align::Left, "Memory", room);
            let text = memory.map_or("?".into(), |m| format!("{} MB", m.0));
            p.text(value, (left, 60.), Align::Left, &text, room);
            p.text(label, (left, 100.), Align::Left, "Running", room);
            p.text(value, (left, 124.), Align::Left, up, room);
            fill(p.c, &Shape::rounded(left, 68., room, 7., 3.5), LINE);
            if let Some((used, all)) = memory {
                let part = (*used as f32 / *all as f32).clamp(0.1, 1.);
                fill(
                    p.c,
                    &Shape::rounded(left, 68., room * part, 7., 3.5),
                    YELLOW,
                );
            }
            let points = busy
                .iter()
                .map(|b| f32::from(*b) / 100.)
                .collect::<Vec<_>>();
            graph(&mut c, &points, (240., -62.), Some(YELLOW), SHADE);
            let mut p = Pen { c: &mut c };
            p.text(
                (&REGULAR, 16., GREY),
                (12., 170.),
                Align::Left,
                "Processor",
                w,
            );
            let now = busy.last().map_or("?".into(), |b| format!("{b}%"));
            p.text((&BOLD, 20., WHITE), (w - 12., 170.), Align::Right, &now, w);
        }
        Scene::Traffic {
            out,
            into,
            link,
            sent,
            address,
            graphs,
        } => {
            all(&mut c, INK);
            let mut p = Pen { c: &mut c };
            let mut number = |(n, unit): &(String, &str), way: &str, y: f32, size, color| {
                p.text((&BOLD, size, color), (12., y), Align::Left, n, 80.);
                let x = 12. + BOLD.width(size, n) + 6.;
                let text = format!("{unit} {way}");
                p.text((&REGULAR, 16., GREY), (x, y), Align::Left, &text, 110.);
            };
            number(out, "out", 47., 32., YELLOW);
            number(into, "in", 197., 21., GREEN);
            p.text(
                (&REGULAR, 16., GREY),
                // On the same line as the number.
                (w - 12., 47.),
                Align::Right,
                link,
                76.,
            );
            p.text(
                (&REGULAR, 16., GREY),
                (w - 12., 197.),
                Align::Right,
                sent,
                96.,
            );
            let part = |g: &[u16]| g.iter().map(|v| f32::from(*v) / 256.).collect::<Vec<_>>();
            graph(&mut c, &part(&graphs[0]), (134., -74.), None, YELLOW);
            graph(&mut c, &part(&graphs[1]), (137., 38.), None, GREEN);
            c.fill(Rect::new(0, 208, width.into(), 32), LINE);
            Pen { c: &mut c }.middle(&BOLD, 231., 20., WHITE, address);
        }
        Scene::Picture {
            live: Some(small),
            title,
            watching,
            pictures,
            data,
            ..
        } => {
            all(&mut c, INK);
            let left = (i32::from(width) - i32::from(small.width)) / 2;
            c.copy_dots((left, 22), small.width.into(), &small.dots);
            let mut p = Pen { c: &mut c };
            p.middle(&BOLD, 188., 26., YELLOW, title);
            p.middle(&BOLD, 210., 17., WHITE, watching);
            let grey = (&REGULAR, 16., GREY);
            let x = side(width.into(), 9.);
            p.text(grey, (x, 230.), Align::Left, pictures, w / 2. - x);
            p.text(grey, (w - x, 230.), Align::Right, data, w / 2. - x - 8.);
        }
        Scene::Picture {
            face: f,
            live: None,
            lit,
            title,
            watching,
            pictures,
            data,
        } => {
            let (back, text, faint) = if *lit {
                (YELLOW, INK, DARK_ON_YELLOW)
            } else {
                (INK, YELLOW, GREY)
            };
            all(&mut c, back);
            // A monitor, with the eyes in it if there is a picture.
            let m = w / 2.;
            fill(&mut c, &Shape::rounded(m - 78., 22., 156., 98., 12.), text);
            fill(&mut c, &Shape::rounded(m - 70., 30., 140., 82., 6.), back);
            fill(&mut c, &Shape::rounded(m - 12., 118., 24., 14., 0.1), text);
            fill(&mut c, &Shape::rounded(m - 38., 130., 76., 8., 4.), text);
            face(&mut c, *f, (m, 77.), 0.28, text, back);
            let mut p = Pen { c: &mut c };
            p.middle(&BOLD, 176., 34., text, title);
            let nobody = pictures.is_empty();
            let (y, size) = if nobody { (212., 20.) } else { (201., 18.) };
            p.middle(&BOLD, y, size, faint, watching);
            let x = side(width.into(), 12.);
            let small = (&REGULAR, 17., faint);
            p.text(small, (x, 227.), Align::Left, pictures, w / 2. - x);
            p.text(small, (w - x, 227.), Align::Right, data, w / 2. - x - 8.);
        }
        Scene::Storage {
            images,
            settings,
            drive,
        } => {
            all(&mut c, INK);
            let both = [("Images", images, YELLOW), ("Settings", settings, GREEN)];
            for (i, (name, space, color)) in both.into_iter().enumerate() {
                let (x, y) = (w * (0.27 + 0.46 * i as f32), 72.);
                let ring = |part: f32| Shape::new().arc(x, y, 42., -1., -1. + 4. * part);
                stroke(&mut c, &ring(1.), 15., LINE);
                let mut p = Pen { c: &mut c };
                let room = w / 2. - 16.;
                p.text((&BOLD, 18., color), (x, 145.), Align::Middle, name, room);
                let Some((card, part, free)) = space else {
                    p.text((&BOLD, 22., GREY), (x, y + 8.), Align::Middle, "?", 60.);
                    continue;
                };
                let filled = (f32::from(*part) / 100.).max(0.01);
                stroke(p.c, &ring(filled), 15., color);
                let text = format!("{part}%");
                p.text((&BOLD, 23., WHITE), (x, y + 8.), Align::Middle, &text, 62.);
                p.text((&REGULAR, 16., WHITE), (x, 164.), Align::Middle, free, room);
                let place = match card {
                    Some(true) => "SD card",
                    Some(false) => "Built in",
                    None => "",
                };
                p.text((&REGULAR, 16., GREY), (x, 182.), Align::Middle, place, room);
            }
            let used = !drive.is_empty();
            c.fill(
                Rect::new(0, 191, width.into(), 49),
                if used { YELLOW } else { LINE },
            );
            let mut p = Pen { c: &mut c };
            let x = side(width.into(), 8.);
            let (small, large) = if used {
                (DARK_ON_YELLOW, INK)
            } else {
                (GREY, WHITE)
            };
            p.text(
                (&REGULAR, 15., small),
                (x, 209.),
                Align::Left,
                "Virtual drive",
                w - 2. * x,
            );
            let name = if used { drive } else { "Empty" };
            p.text(
                (&BOLD, 20., large),
                (x, 231.),
                Align::Left,
                name,
                w - 2. * x,
            );
        }
        Scene::Computer {
            title,
            time,
            cables,
            locks,
            day,
        } => {
            all(&mut c, YELLOW);
            let mut p = Pen { c: &mut c };
            p.text((&BOLD, 26., INK), (14., 42.), Align::Left, title, w - 28.);
            p.text(
                (&REGULAR, 17., DARK_ON_YELLOW),
                (14., 62.),
                Align::Left,
                time,
                w - 28.,
            );
            let half = (w - 38.) / 2.;
            for (i, (name, (is, good))) in ["HDMI", "USB"].into_iter().zip(cables).enumerate() {
                let x = 14. + i as f32 * (half + 10.);
                fill(p.c, &Shape::rounded(x, 74., half, 62., 10.), INK);
                let m = x + half / 2.;
                p.text((&BOLD, 21., WHITE), (m, 100.), Align::Middle, name, half);
                let color = if *good { GREEN } else { GREY };
                p.text(
                    (&REGULAR, 16., color),
                    (m, 124.),
                    Align::Middle,
                    is,
                    half - 8.,
                );
            }
            let third = (w - 44.) / 3.;
            let on = locks.unwrap_or_default();
            for (i, name) in ["Num", "Caps", "Scroll"].into_iter().enumerate() {
                let x = 14. + i as f32 * (third + 8.);
                let (back, text) = if on[i] {
                    (INK, YELLOW)
                } else {
                    (LINE_ON_YELLOW, DARK_ON_YELLOW)
                };
                fill(p.c, &Shape::rounded(x, 146., third, 30., 8.), back);
                p.text(
                    (&BOLD, 16., text),
                    (x + third / 2., 167.),
                    Align::Middle,
                    name,
                    third,
                );
            }
            let text = "On during the last 24 hours";
            p.text(
                (&REGULAR, 15., DARK_ON_YELLOW),
                (14., 199.),
                Align::Left,
                text,
                w - 28.,
            );
            let scale = |x: u16| 14 + i32::from(x) * (i32::from(width) - 28) / i32::from(DAY_WIDTH);
            c.fill(
                Rect::new(14, 208, i32::from(width) - 28, 16),
                LINE_ON_YELLOW,
            );
            for (from, to) in day {
                let x = scale(*from);
                c.fill(Rect::new(x, 208, (scale(*to) - x).max(1), 16), INK);
            }
        }
        Scene::Events { rows } => {
            all(&mut c, INK);
            Pen { c: &mut c }.text(
                (&BOLD, 24., YELLOW),
                (14., 42.),
                Align::Left,
                "What happened",
                w,
            );
            let last = rows.len().saturating_sub(1) as i32;
            c.fill(Rect::new(76, 70, 3, 36 * last), LINE);
            for (i, (time, what)) in rows.iter().enumerate() {
                let y = 70. + 36. * i as f32;
                let (text, dot, r) = if i == 0 {
                    (YELLOW, YELLOW, 7.)
                } else {
                    (WHITE, GREY, 5.)
                };
                disc(&mut c, 77.5, y, r, dot);
                let mut p = Pen { c: &mut c };
                p.text(
                    (&REGULAR, 16., GREY),
                    (64., y + 6.),
                    Align::Right,
                    time,
                    52.,
                );
                let letters = if i == 0 { &BOLD } else { &REGULAR };
                p.text(
                    (letters, 18., text),
                    (94., y + 6.),
                    Align::Left,
                    what,
                    w - 104.,
                );
            }
        }
        Scene::Power {
            title,
            hint,
            keys,
            held,
        } => {
            all(&mut c, INK);
            Pen { c: &mut c }.text(
                (&BOLD, 25., YELLOW),
                (18., 42.),
                Align::Left,
                title,
                w - 36.,
            );
            for (key, r) in key_areas(width.into()) {
                let works = match key {
                    Key::Power => keys.power,
                    Key::Reset => keys.reset,
                };
                let (text, back) = if works { (WHITE, LINE) } else { (FAINT, EMPTY) };
                draw_key(&mut c, key, r, text, back);
                if let Some((power, part, force)) = held
                    && *power == (key == Key::Power)
                {
                    let (below, above) = if *force {
                        (Some(YELLOW), RED)
                    } else {
                        (None, YELLOW)
                    };
                    if let Some(b) = below {
                        draw_key(&mut c, key, r, INK, b);
                    }
                    let mut full = c.clone();
                    draw_key(&mut full, key, r, INK, above);
                    let done = r.width * i32::from(*part) / 256;
                    c.copy(&full, Rect::new(r.x, r.y, done, r.height));
                }
            }
            let color = if held.is_some() { WHITE } else { GREY };
            Pen { c: &mut c }.middle(&REGULAR, 215., 19., color, hint);
        }
        Scene::Update { percent } => {
            all(&mut c, INK);
            let f = Face::still(Mood::Down);
            face(&mut c, f, (w / 2., 72.), 0.55, YELLOW, INK);
            Pen { c: &mut c }.middle(&BOLD, 174., 28., YELLOW, "Updating");
            let long = w - 60.;
            fill(&mut c, &Shape::rounded(30., 188., long, 10., 5.), LINE);
            let done = (long * f32::from(*percent) / 100.).max(10.);
            fill(&mut c, &Shape::rounded(30., 188., done, 10., 5.), YELLOW);
            Pen { c: &mut c }.middle(&REGULAR, 225., 19., WHITE, "Do not unplug");
        }
    }
    c
}

/// A graph over the whole width. `base` is where zero is, and how high the largest value is above it. The newest value is on the right.
fn graph(c: &mut Colors, points: &[f32], base: (f32, f32), line: Option<Rgb>, below: Rgb) {
    if points.len() < 2 {
        return;
    }
    let w = c.width() as f32;
    let step = w / (POINTS - 1) as f32;
    let left = w - step * (points.len() - 1) as f32;
    let at = |(i, v): (usize, &f32)| (left + step * i as f32, base.0 + base.1 * v.min(1.));
    let mut top = Shape::new().to(left, at((0, &points[0])).1);
    for p in points.iter().enumerate().skip(1).map(at) {
        top = top.line(p.0, p.1);
    }
    let area = top.clone().line(w, base.0).line(left, base.0);
    fill(c, &area, below);
    if let Some(color) = line {
        stroke(c, &top, 3., color);
    }
}

/// The pages have so many lines.
pub(crate) const LINES: u16 = 240;

/// Draws a scene and, at the top, how many pages there are and which one this is. On a higher screen that is in the middle.
pub fn show(sheet: &Sheet, width: u16, height: u16) -> Colors {
    let page = page(sheet, width, LINES);
    if height == LINES {
        return page;
    }
    let mut c = Colors::new(width, height);
    let above = i32::from(height.saturating_sub(LINES) / 2);
    for y in 0..i32::from(height) {
        // The first and the last line go on to the edges.
        c.copy_line(y, &page, (y - above).clamp(0, i32::from(LINES) - 1));
    }
    c
}

fn page(sheet: &Sheet, width: u16, height: u16) -> Colors {
    let mut c = paint(&sheet.scene, width, height);
    let Some((at, count)) = sheet.page else {
        return c;
    };
    let yellow = c.get(0, 0) == YELLOW.to_565();
    let (on, off) = if yellow {
        (INK, LINE_ON_YELLOW)
    } else {
        (YELLOW, LINE)
    };
    let (gap, left) = (4., side(width.into(), 7.));
    let long = (f32::from(width) - 2. * left + gap) / f32::from(count) - gap;
    for i in 0..count {
        let x = left + (long + gap) * f32::from(i);
        let color = if i == at { on } else { off };
        fill(&mut c, &Shape::rounded(x, 7., long, 5., 2.5), color);
    }
    c
}

fn draw_key(c: &mut Colors, key: Key, r: Rect, text: Rgb, back: Rgb) {
    let (x, y) = (r.x as f32, r.y as f32);
    let (w, h) = (r.width as f32, r.height as f32);
    fill(c, &Shape::rounded(x, y, w, h, 16.), back);
    let m = x + w / 2.;
    let (name, signs) = match key {
        Key::Power => (
            "Power",
            [
                Shape::new().arc(m, 106.3, 20., 2.507, -0.507),
                Shape::new().to(m, 82.).line(m, 102.),
            ],
        ),
        Key::Reset => (
            "Reset",
            [
                Shape::new().arc(m, 104., 19., -0.2, 3.43),
                Shape::new()
                    .to(m + 14., 78.)
                    .line(m + 14., 90.)
                    .line(m + 2., 90.),
            ],
        ),
    };
    for s in &signs {
        stroke(c, s, 5., text);
    }
    BOLD.draw(c, (m, 158.), 21., Align::Middle, text, name);
}

/// For the test of a display: all its edges, its colours in order, and which way is up.
pub fn sample(width: u16, height: u16) -> Colors {
    let mut c = Colors::new(width, height);
    let (w, h) = (i32::from(width), i32::from(height));
    all(&mut c, WHITE);
    c.fill(Rect::new(2, 2, w - 4, h - 4), INK);
    let colors = [
        ("red", Rgb(255, 0, 0)),
        ("green", Rgb(0, 255, 0)),
        ("blue", Rgb(0, 0, 255)),
    ];
    let part = (w - 40) / 3;
    for (i, (name, color)) in colors.into_iter().enumerate() {
        let x = 20 + i as i32 * part;
        c.fill(Rect::new(x, 20, part, 60), color);
        let at = ((x + part / 2) as f32, 104.);
        BOLD.draw(&mut c, at, 18., Align::Middle, WHITE, name);
    }
    let mut p = Pen { c: &mut c };
    p.middle(&BOLD, 150., 30., YELLOW, "This way up");
    p.middle(&REGULAR, 186., 20., WHITE, "Touch the screen");
    c
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use gluur_core::board::Touch;
    use gluur_core::power::{Computer, Locks, Usb};
    use gluur_core::screen::{Facts, Keys, Place, Seen, Setup, Space};
    use gluur_core::video::{Signal, Small};

    use super::*;
    use crate::keeper::tests::nothing;
    use crate::{Keeper, Touched, Traffic, Vitals};

    fn place() -> Place {
        Place {
            name: "gluur.local".into(),
            address: Some([192, 0, 2, 34].into()),
            v6: false,
        }
    }

    fn facts() -> Facts {
        Facts {
            pictures: 30,
            kilobits: 4012,
            usb: Some(Usb::Ready),
            locks: Some(Locks {
                num: true,
                caps: false,
                scroll: false,
            }),
            images: Some(Space {
                card: Some(true),
                free: 5200,
                all: 14_100,
            }),
            settings: Some(Space {
                card: Some(false),
                free: 905,
                all: 973,
            }),
            drive: "debian-13.2.0-amd64-netinst.iso".into(),
        }
    }

    /// All pages, and what a person would do to see them. With GLUUR_PICTURES they are stored in that folder.
    #[test]
    fn each_page_is_different_and_fits() {
        let s = Duration::from_secs(1);
        let folder = std::env::var_os("GLUUR_PICTURES").map(std::path::PathBuf::from);
        let long = Place {
            name: format!("{}.local", "wide-name".repeat(7)),
            address: Some([255; 4].into()),
            ..place()
        };
        let signal = Signal::Active {
            width: 1920,
            height: 1080,
            fps: 60,
        };
        let keys = Keys {
            power: true,
            reset: true,
        };
        let on = Seen {
            signal,
            computer: Computer::On,
            keys,
            ..nothing()
        };
        let setup = |setup| Seen { setup, ..nothing() };
        let watched = Seen { viewers: 2, ..on };
        let used = Seen {
            control: Some(12 * 60),
            ..watched
        };
        let update = Seen {
            update: Some(60),
            ..on
        };
        let broken = Seen {
            keys: Keys {
                reset: false,
                ..keys
            },
            ..on
        };
        // The name, where it is, what the server says, the port, the taps, and for how long the power key is held then.
        type Case<'a> = (
            &'a str,
            Option<Place>,
            Option<Seen>,
            u16,
            usize,
            Option<Duration>,
        );
        let cases: Vec<Case> = vec![
            (
                "1-setup",
                Some(place()),
                Some(setup(Setup::Open)),
                443,
                0,
                None,
            ),
            (
                "1-setup-port",
                Some(long.clone()),
                Some(setup(Setup::Open)),
                65535,
                0,
                None,
            ),
            (
                "1-setup-closed",
                Some(place()),
                Some(setup(Setup::Closed)),
                443,
                0,
                None,
            ),
            ("2-ready", Some(place()), Some(on), 443, 0, None),
            ("2-starting", None, None, 443, 0, None),
            ("3-watched", Some(place()), Some(watched), 443, 0, None),
            ("4-in-use", Some(place()), Some(used), 443, 0, None),
            ("5-vitals", Some(place()), Some(on), 443, 1, None),
            ("5-traffic", Some(place()), Some(on), 443, 2, None),
            ("5-traffic-port", Some(long), Some(watched), 65535, 2, None),
            ("5-picture", Some(place()), Some(on), 443, 3, None),
            ("5-picture-lit", Some(place()), Some(watched), 443, 3, None),
            ("5-picture-live", Some(place()), Some(watched), 443, 3, None),
            ("5-storage", Some(place()), Some(on), 443, 4, None),
            ("5-computer", Some(place()), Some(on), 443, 5, None),
            ("5-events", Some(place()), Some(on), 443, 6, None),
            ("7-power", Some(place()), Some(on), 443, 7, None),
            ("7-power-one", Some(place()), Some(broken), 443, 7, None),
            ("8-hold", Some(place()), Some(on), 443, 7, Some(s * 5 / 4)),
            ("8-hold-more", Some(place()), Some(on), 443, 7, Some(4 * s)),
            (
                "9-no-network",
                Some(Place {
                    address: None,
                    ..place()
                }),
                Some(on),
                443,
                0,
                None,
            ),
            ("10-update", Some(place()), Some(update), 443, 0, None),
        ];
        for width in [280, 240] {
            let t = Instant::now();
            let mut seen = vec![sample(width, 240)];
            for (name, place, says, port, taps, hold) in cases.iter().cloned() {
                let mut k = Touched::new(Keeper::new(port, t), (width, 240), t);
                if let Some(p) = place {
                    k.place(p, t);
                }
                if let Some(s) = says {
                    k.seen(s, true, t);
                    k.seen(Seen { logins: 9, ..s }, false, t);
                }
                k.facts(facts());
                let live = name == "5-picture-live";
                for i in 0..90u32 {
                    let wave = |by: u32| (i * by) % 17 * 3 + i % 5;
                    k.measured(Vitals {
                        temperature: Some(48),
                        busy: Some(wave(7) as u8),
                        memory: Some((61, 244)),
                        up: 274_000,
                        traffic: Some(Traffic {
                            out: 90 * wave(5),
                            into: 4 * wave(3),
                            sent: 1830,
                        }),
                        link: Some(100),
                    });
                }
                for _ in 0..taps {
                    k.touch(Touch::At(5, 235), t);
                    k.touch(Touch::Up, t);
                }
                if live {
                    let room = k.room(t).unwrap();
                    let dots = (0..240 * 135).map(|i| i as u16 ^ 0x5a5a).collect();
                    assert_eq!(room, (width, 136));
                    k.live(Some(Small {
                        width: 240,
                        height: 135,
                        dots,
                    }));
                } else {
                    assert_eq!(k.room(t).is_some(), name.starts_with("5-picture"));
                }
                let mut now = t;
                if let Some(time) = hold {
                    k.touch(Touch::At(60, 100), t);
                    now += time;
                    assert_eq!(k.work(now), None);
                }
                let sheet = k.sheet(now);
                assert_eq!(sheet, k.sheet(now));
                let p = show(&sheet, width, 240);
                assert!(!seen.contains(&p), "{name} looks like another one");
                // Only graphs and live pictures touch the sides.
                let edge = p.get(0, 20);
                assert!(
                    live || (14..28)
                        .all(|y| p.get(0, y) == edge && p.get(i32::from(width) - 1, y) == edge),
                    "{name}"
                );
                if width == 280 && name != "5-vitals" {
                    nothing_in_the_corners(&p, name);
                }
                if let Some(f) = &folder {
                    std::fs::write(f.join(format!("{width}-{name}.png")), p.to_png()).unwrap();
                }
                seen.push(p);
            }
        }
    }

    /// Nobody sees what is there, so it is only the ground. The graph of the processor may go on.
    fn nothing_in_the_corners(p: &Colors, name: &str) {
        for y in (0..44).chain(196..240) {
            let up = (44 - y).max(y - 195);
            for x in (0..44).filter(|x| (44 - x) * (44 - x) + up * up > 45 * 45) {
                for x in [x, 279 - x] {
                    assert_eq!(p.get(x, y), p.get(0, y), "{name}: {x}, {y}");
                }
            }
        }
    }

    #[test]
    fn eyes_close_without_a_change_of_the_rest() {
        let scene = |lids| Scene::Main {
            face: Face {
                mood: Mood::Awake,
                lids,
                look: (0, 0),
            },
            lit: true,
            title: "2 watching".into(),
            problem: false,
            text: "gluur.local".into(),
        };
        let open = paint(&scene(0), 280, 240);
        let middle = |c: &Colors| c.get(140 - 37, 79);
        assert_eq!(middle(&open), INK.to_565());
        let closed = paint(&scene(Face::CLOSED), 280, 240);
        assert_eq!(middle(&closed), YELLOW.to_565());
        for y in 145..240 {
            for x in 0..280 {
                assert_eq!(open.get(x, y), closed.get(x, y));
            }
        }
    }
}
