//! The pages for a screen with colours: 240 lines, and 240 or 300 columns.

use tiny_screen::smooth::{Align, BOLD, Face as Letters, REGULAR, Shape, disc, fill, stroke};
use tiny_screen::{Canvas, Colors, Qr, Rect, Rgb};

use crate::Scene;
use crate::scene::{Face, Mood};
use crate::touched::{Key, key_areas};

const INK: Rgb = Rgb(0x16, 0x18, 0x1d);
const YELLOW: Rgb = Rgb(0xff, 0xcf, 0x33);
const WHITE: Rgb = Rgb(255, 255, 255);
const GREY: Rgb = Rgb(0xa9, 0xaf, 0xbb);
const RED: Rgb = Rgb(0xff, 0x9d, 0x94);
const LINE: Rgb = Rgb(0x35, 0x3a, 0x44);
const LINE_ON_YELLOW: Rgb = Rgb(0xc9, 0x9b, 0x10);
/// Behind a key that does nothing.
const EMPTY: Rgb = Rgb(0x1f, 0x22, 0x29);
const FAINT: Rgb = Rgb(0x5b, 0x62, 0x70);

/// Nobody can read less than this from a distance. A longer text loses its end.
const SMALLEST: f32 = 13.;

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
        self.text(
            (letters, size, color),
            (w / 2., y),
            Align::Middle,
            text,
            w - 24.,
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
                let x = i32::from(width) - side - 14;
                left = x as f32;
                let (x0, y0, s) = (x as f32, 12., side as f32);
                fill(&mut c, &Shape::rounded(x0, y0, s, s, 8.), WHITE);
                for y in 0..q.side() {
                    for i in 0..q.side() {
                        if q.is_dark(i, y) {
                            let at = Rect::new(x + (i + 1) * step, 12 + (y + 1) * step, step, step);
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
        Scene::Details { lit, name, rows } => {
            all(&mut c, if *lit { YELLOW } else { INK });
            let (title, value, label, line) = if *lit {
                (INK, INK, INK, LINE_ON_YELLOW)
            } else {
                (YELLOW, WHITE, GREY, LINE)
            };
            let mut p = Pen { c: &mut c };
            p.text((&BOLD, 25., title), (18., 42.), Align::Left, name, w - 36.);
            for (i, (what, is)) in rows.iter().enumerate() {
                let y = 88. + 39. * i as f32;
                p.text((&REGULAR, 20., label), (18., y), Align::Left, what, w);
                let room = w - 36. - REGULAR.width(20., what) - 12.;
                p.text((&BOLD, 20., value), (w - 18., y), Align::Right, is, room);
                if i + 1 < rows.len() {
                    let y = 101 + 39 * i as i32;
                    p.c.fill(Rect::new(18, y, i32::from(width) - 36, 1), line);
                }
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
    use gluur_core::power::Computer;
    use gluur_core::screen::{Keys, Place, Seen, Setup};
    use gluur_core::video::Signal;

    use super::*;
    use crate::keeper::tests::nothing;
    use crate::{Keeper, Touched};

    fn place() -> Place {
        Place {
            name: "gluur.local".into(),
            address: Some([192, 0, 2, 34].into()),
            v6: false,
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
            ("5-details", Some(place()), Some(on), 443, 1, None),
            ("6-details-lit", Some(place()), Some(watched), 443, 1, None),
            ("6-details-long", Some(long), Some(watched), 65535, 1, None),
            ("7-power", Some(place()), Some(on), 443, 2, None),
            ("7-power-one", Some(place()), Some(broken), 443, 2, None),
            ("8-hold", Some(place()), Some(on), 443, 2, Some(s * 5 / 4)),
            ("8-hold-more", Some(place()), Some(on), 443, 2, Some(4 * s)),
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
        for width in [300, 240] {
            let t = Instant::now();
            let mut seen = vec![sample(width, 240)];
            for (name, place, says, port, taps, hold) in cases.iter().cloned() {
                let mut k = Touched::new(Keeper::new(port, t), (width, 240), t);
                if let Some(p) = place {
                    k.place(p, t);
                }
                if let Some(s) = says {
                    k.seen(s, true, t);
                }
                for _ in 0..taps {
                    k.touch(Touch::At(5, 235), t);
                    k.touch(Touch::Up, t);
                }
                let mut now = t;
                if let Some(time) = hold {
                    k.touch(Touch::At(60, 100), t);
                    now += time;
                    assert_eq!(k.work(now), None);
                }
                let scene = k.scene(now);
                assert_eq!(scene, k.scene(now));
                let p = paint(&scene, width, 240);
                assert!(!seen.contains(&p), "{name} looks like another one");
                // Nothing touches the sides.
                let edge = p.get(0, 100);
                assert!(
                    (60..160)
                        .all(|y| p.get(0, y) == edge && p.get(i32::from(width) - 1, y) == edge),
                    "{name}"
                );
                if let Some(f) = &folder {
                    std::fs::write(f.join(format!("{width}-{name}.png")), p.to_png()).unwrap();
                }
                seen.push(p);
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
        let open = paint(&scene(0), 300, 240);
        let middle = |c: &Colors| c.get(150 - 37, 79);
        assert_eq!(middle(&open), INK.to_565());
        let closed = paint(&scene(Face::CLOSED), 300, 240);
        assert_eq!(middle(&closed), YELLOW.to_565());
        for y in 145..240 {
            for x in 0..300 {
                assert_eq!(open.get(x, y), closed.get(x, y));
            }
        }
    }
}
