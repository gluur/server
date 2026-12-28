//! Shapes, lines and letters with soft edges, for displays with colours.

use std::sync::OnceLock;

use crate::{Canvas, Colors, Rect, Rgb};

type Point = (f32, f32);

/// An area with one or more closed outlines. An outline that runs the other way round makes a hole.
#[derive(Debug, Clone, Default)]
pub struct Shape {
    outlines: Vec<Vec<Point>>,
}

/// Curves become so many lines. That is enough for everything that fits on such a display.
const STEPS: usize = 8;

impl Shape {
    pub fn new() -> Self {
        Shape::default()
    }

    pub fn to(mut self, x: f32, y: f32) -> Self {
        self.outlines.push(vec![(x, y)]);
        self
    }

    pub fn line(mut self, x: f32, y: f32) -> Self {
        self.last().push((x, y));
        self
    }

    /// A curve with one control point.
    pub fn curve(mut self, cx: f32, cy: f32, x: f32, y: f32) -> Self {
        let o = self.last();
        let (ax, ay) = o.last().copied().unwrap_or((cx, cy));
        o.extend((1..=STEPS).map(|i| {
            let t = i as f32 / STEPS as f32;
            let (a, b, c) = ((1. - t) * (1. - t), 2. * t * (1. - t), t * t);
            (a * ax + b * cx + c * x, a * ay + b * cy + c * y)
        }));
        self
    }

    /// A part of a circle around this point, from one angle to another, in quarters of a turn. 0 is right and 1 is down.
    pub fn arc(mut self, cx: f32, cy: f32, r: f32, from: f32, to: f32) -> Self {
        let steps = ((to - from).abs() * 10.).ceil().max(1.) as usize;
        let o = self.last();
        o.extend((0..=steps).map(|i| {
            let a = (from + (to - from) * i as f32 / steps as f32) * std::f32::consts::FRAC_PI_2;
            (cx + r * a.cos(), cy + r * a.sin())
        }));
        self
    }

    pub fn rounded(x: f32, y: f32, w: f32, h: f32, r: f32) -> Self {
        Shape::new()
            .to(x + r, y)
            .arc(x + w - r, y + r, r, -1., 0.)
            .arc(x + w - r, y + h - r, r, 0., 1.)
            .arc(x + r, y + h - r, r, 1., 2.)
            .arc(x + r, y + r, r, 2., 3.)
    }

    /// `x` and `y` are where its zero point goes.
    pub fn placed(mut self, x: f32, y: f32, scale: f32) -> Self {
        for p in self.outlines.iter_mut().flatten() {
            *p = (x + p.0 * scale, y + p.1 * scale);
        }
        self
    }

    fn last(&mut self) -> &mut Vec<Point> {
        if self.outlines.is_empty() {
            self.outlines.push(Vec::new());
        }
        self.outlines.last_mut().expect("there is one now")
    }

    /// The pixels that it can touch.
    fn area(&self, more: f32) -> Rect {
        let points = self.outlines.iter().flatten();
        let (mut a, mut b) = ((f32::MAX, f32::MAX), (f32::MIN, f32::MIN));
        for p in points {
            a = (a.0.min(p.0), a.1.min(p.1));
            b = (b.0.max(p.0), b.1.max(p.1));
        }
        if a.0 > b.0 {
            return Rect::new(0, 0, 0, 0);
        }
        let (x, y) = ((a.0 - more).floor() as i32, (a.1 - more).floor() as i32);
        let (right, bottom) = ((b.0 + more).ceil() as i32, (b.1 + more).ceil() as i32);
        Rect::new(x, y, right - x, bottom - y)
    }
}

/// Fills a shape. A pixel at its edge gets as much of the colour as the shape covers of it.
pub fn fill(c: &mut Colors, shape: &Shape, color: Rgb) {
    let all = shape.area(0.);
    let r = all.within(c.area());
    if r.width == 0 || r.height == 0 {
        return;
    }
    // For each pixel, how much the covered part changes from the one before it. The last one of each line is for what is right of it.
    let (w, h) = (r.width as usize, r.height as usize);
    let mut change = vec![0f32; (w + 2) * h];
    let (left, top) = (r.x as f32, r.y as f32);
    for o in &shape.outlines {
        let ends = o.iter().skip(1).chain(o.first());
        for (a, b) in o.iter().zip(ends) {
            let at = |p: &Point| (p.0 - left, p.1 - top);
            edge(&mut change, w, h, at(a), at(b));
        }
    }
    for (y, line) in change.chunks(w + 2).enumerate() {
        let mut covered = 0.;
        for (x, d) in line[..w].iter().enumerate() {
            covered += d;
            let part = (covered.abs().min(1.) * 256.).round() as u32;
            c.blend(r.x + x as i32, r.y + y as i32, color, part);
        }
    }
}

fn edge(change: &mut [f32], w: usize, h: usize, a: Point, b: Point) {
    if a.1 == b.1 {
        return;
    }
    let (sign, a, b) = if a.1 < b.1 { (1., a, b) } else { (-1., b, a) };
    let slope = (b.0 - a.0) / (b.1 - a.1);
    let last = (b.1.ceil().max(0.) as usize).min(h);
    for y in a.1.max(0.) as usize..last {
        let (from, to) = (a.1.max(y as f32), b.1.min((y + 1) as f32));
        if to <= from {
            continue;
        }
        let x = |y: f32| (a.0 + (y - a.1) * slope).clamp(0., w as f32);
        let (x0, x1) = (x(from), x(to));
        let (x0, x1) = (x0.min(x1), x0.max(x1));
        let height = sign * (to - from);
        let line = &mut change[y * (w + 2)..][..w + 2];
        let first = x0 as usize;
        if x1 <= (first + 1) as f32 {
            // All in one pixel: what is right of the middle of the edge is covered.
            let covered = height * (1. - ((x0 + x1) / 2. - first as f32));
            line[first] += covered;
            line[first + 1] += height - covered;
            continue;
        }
        // The area right of the edge, up to this place.
        let until = |right: f32| {
            let passed = (right.min(x1) - x0).max(0.);
            height * (passed * passed / (2. * (x1 - x0)) + (right - x1).max(0.))
        };
        let (mut before, mut last) = (0., 0.);
        let until_end = &mut line[first..=x1.ceil() as usize];
        for (px, change) in until_end.iter_mut().enumerate() {
            let area = until((first + px + 1) as f32);
            *change += area - before - last;
            (last, before) = (area - before, area);
        }
    }
}

/// Draws the outline of a shape with round ends and corners. It is not closed.
pub fn stroke(c: &mut Colors, shape: &Shape, width: f32, color: Rgb) {
    for o in &shape.outlines {
        let one = Shape {
            outlines: vec![o.clone()],
        };
        let r = one.area(width / 2. + 1.).within(c.area());
        let ends = if o.len() == 1 { &o[..] } else { &o[1..] };
        for y in r.y..r.y + r.height {
            for x in r.x..r.x + r.width {
                let p = (x as f32 + 0.5, y as f32 + 0.5);
                let near = o.iter().zip(ends).map(|(a, b)| distance(p, *a, *b));
                let near = near.fold(f32::MAX, f32::min).sqrt();
                let part = (width / 2. + 0.5 - near).clamp(0., 1.);
                c.blend(x, y, color, (part * 256.).round() as u32);
            }
        }
    }
}

/// The square of the distance from a point to a line from `a` to `b`.
fn distance(p: Point, a: Point, b: Point) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let long = dx * dx + dy * dy;
    let t = if long == 0. {
        0.
    } else {
        (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / long).clamp(0., 1.)
    };
    let (x, y) = (p.0 - a.0 - t * dx, p.1 - a.1 - t * dy);
    x * x + y * y
}

pub fn disc(c: &mut Colors, x: f32, y: f32, r: f32, color: Rgb) {
    stroke(c, &Shape::new().to(x, y), 2. * r, color);
}

// ---- Letters ----

/// Letters that can have any size.
#[derive(Debug)]
pub struct Face {
    letters: &'static str,
    lines: OnceLock<Vec<&'static str>>,
}

/// Inter, for normal text. Its licence is in `fonts/`.
pub static REGULAR: Face = Face {
    letters: include_str!("../fonts/inter-regular.txt"),
    lines: OnceLock::new(),
};
pub static BOLD: Face = Face {
    letters: include_str!("../fonts/inter-semibold.txt"),
    lines: OnceLock::new(),
};

/// Where the given place is in the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Middle,
    Right,
}

impl Face {
    /// Its width with 1000 units per em, and its outline as text. A letter that we do not have becomes a question mark.
    fn letter(&self, c: char) -> (f32, &'static str) {
        let n = if (' '..='~').contains(&c) { c } else { '?' };
        let lines = self.lines.get_or_init(|| self.letters.lines().collect());
        let line = lines.get(n as usize - 32).copied().unwrap_or("");
        let mut parts = line.splitn(3, ' ').skip(1);
        let width = parts.next().and_then(|w| w.parse().ok()).unwrap_or(0.);
        (width, parts.next().unwrap_or(""))
    }

    pub fn width(&self, size: f32, text: &str) -> f32 {
        let all: f32 = text.chars().map(|c| self.letter(c).0).sum();
        all * size / 1000.
    }

    /// `at` is on the line on which the letters stand.
    pub fn draw(&self, c: &mut Colors, at: Point, size: f32, align: Align, color: Rgb, text: &str) {
        let width = self.width(size, text);
        let mut x = match align {
            Align::Left => at.0,
            Align::Middle => at.0 - width / 2.,
            Align::Right => at.0 - width,
        };
        for l in text.chars() {
            let (width, outline) = self.letter(l);
            fill(c, &shape(outline).placed(x, at.1, size / 1000.), color);
            x += width * size / 1000.;
        }
    }
}

fn shape(text: &str) -> Shape {
    let mut s = Shape::new();
    let mut rest = text;
    while let Some(kind) = rest.chars().next() {
        rest = &rest[kind.len_utf8()..];
        let end = rest.find(['M', 'L', 'Q', 'Z']).unwrap_or(rest.len());
        let (numbers, more) = rest.split_at(end);
        rest = more;
        let n: Vec<f32> = numbers.split(' ').filter_map(|n| n.parse().ok()).collect();
        s = match (kind, &n[..]) {
            ('M', &[x, y]) => s.to(x, y),
            ('L', &[x, y]) => s.line(x, y),
            ('Q', &[a, b, x, y]) => s.curve(a, b, x, y),
            _ => s,
        };
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHITE: Rgb = Rgb(255, 255, 255);

    /// How many pixels are covered, with the parts at the edges.
    fn area(c: &Colors) -> f32 {
        let all = c.lines().flatten().map(|p| f32::from(p >> 5 & 63) / 63.);
        all.sum()
    }

    #[test]
    fn a_shape_covers_as_much_as_it_should() {
        let near = |shape: Shape, wanted: f32| {
            let mut c = Colors::new(100, 100);
            fill(&mut c, &shape, WHITE);
            let is = area(&c);
            assert!((is - wanted).abs() < wanted * 0.01 + 0.5, "{is} {wanted}");
        };
        let quad = |x: f32, y: f32, w: f32, h: f32| {
            Shape::new()
                .to(x, y)
                .line(x + w, y)
                .line(x + w, y + h)
                .line(x, y + h)
        };
        near(quad(10., 10., 20., 30.), 600.);
        near(quad(10.25, 10.5, 20., 30.), 600.);
        near(quad(-10., -10., 20., 30.), 200.);
        near(quad(90., 90., 50., 50.), 100.);
        // Flat and steep edges.
        near(
            Shape::new().to(5., 5.).line(95., 20.).line(10., 90.),
            3787.5,
        );
        near(Shape::new().to(5., 5.).line(95., 7.).line(95., 8.), 45.);
        let circle = std::f32::consts::PI * 400.;
        near(Shape::rounded(20., 20., 40., 40., 20.), circle);
        // A hole.
        let mut ring = quad(10., 10., 40., 40.);
        ring = ring
            .to(20., 20.)
            .line(20., 40.)
            .line(40., 40.)
            .line(40., 20.);
        near(ring, 1200.);
        let mut c = Colors::new(100, 100);
        disc(&mut c, 50., 50., 20., WHITE);
        assert!((area(&c) - circle).abs() < 15.);
    }

    #[test]
    fn nothing_outside_breaks_it() {
        let mut c = Colors::new(10, 10);
        for (x, y) in [(-500., 0.), (500., 5.), (5., -500.), (5., 500.)] {
            BOLD.draw(&mut c, (x, y), 30., Align::Middle, WHITE, "Wg@");
            disc(&mut c, x, y, 9., WHITE);
        }
        assert_eq!(area(&c), 0.);
        fill(&mut c, &Shape::new(), WHITE);
        stroke(&mut c, &Shape::new(), 3., WHITE);
    }

    #[test]
    fn all_letters_are_there() {
        for face in [&REGULAR, &BOLD] {
            assert_eq!(face.letters.lines().count(), 95);
            for (i, line) in face.letters.lines().enumerate() {
                assert!(line.starts_with(&format!("{} ", i + 32)));
            }
            for c in '!'..='~' {
                let mut p = Colors::new(60, 60);
                let text = c.to_string();
                face.draw(&mut p, (30., 40.), 30., Align::Middle, WHITE, &text);
                assert!(area(&p) > 5., "{c}");
            }
            assert_eq!(face.width(20., "é"), face.width(20., "?"));
        }
        assert!(BOLD.width(20., "abc") > REGULAR.width(20., "abc"));
    }
}
