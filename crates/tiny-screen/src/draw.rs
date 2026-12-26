//! Shapes, small pictures and text, on every [`Canvas`].

use crate::{Canvas, Mono, Rect, Style};

pub fn line<C: Canvas>(c: &mut C, from: (i32, i32), to: (i32, i32), color: C::Color) {
    let (dx, dy) = ((to.0 - from.0).abs(), -(to.1 - from.1).abs());
    let (sx, sy) = ((to.0 - from.0).signum(), (to.1 - from.1).signum());
    let ((mut x, mut y), mut e) = (from, dx + dy);
    loop {
        c.set(x, y, color);
        if (x, y) == to {
            return;
        }
        let twice = 2 * e;
        if twice >= dy {
            e += dy;
            x += sx;
        }
        if twice <= dx {
            e += dx;
            y += sy;
        }
    }
}

/// The edge of a rectangle, one pixel wide and inside it.
pub fn frame<C: Canvas>(c: &mut C, r: Rect, color: C::Color) {
    if r.width < 1 || r.height < 1 {
        return;
    }
    c.fill(Rect::new(r.x, r.y, r.width, 1), color);
    c.fill(Rect::new(r.x, r.y + r.height - 1, r.width, 1), color);
    c.fill(Rect::new(r.x, r.y, 1, r.height), color);
    c.fill(Rect::new(r.x + r.width - 1, r.y, 1, r.height), color);
}

/// A filled ellipse that touches all four sides of the rectangle.
pub fn ellipse<C: Canvas>(c: &mut C, r: Rect, color: C::Color) {
    let (w, h) = (i64::from(r.width), i64::from(r.height));
    for y in 0..h {
        for x in 0..w {
            // Twice the distance of the middle of the pixel from the middle of the ellipse.
            let (dx, dy) = (2 * x + 1 - w, 2 * y + 1 - h);
            if dx * dx * h * h + dy * dy * w * w <= w * w * h * h {
                c.set(r.x + x as i32, r.y + y as i32, color);
            }
        }
    }
}

/// The lit pixels of a small picture, with its top left corner here. What is under its dark pixels stays.
pub fn stamp<C: Canvas>(c: &mut C, x: i32, y: i32, picture: &Mono, color: C::Color) {
    for j in 0..picture.height() {
        for i in (0..picture.width()).filter(|i| picture.get(*i, j)) {
            c.set(x + i, y + j, color);
        }
    }
}

/// Writes text with the top left corner of its first letter here, and returns where the next letter would begin.
pub fn text<C: Canvas>(
    c: &mut C,
    x: i32,
    y: i32,
    style: Style,
    text: &str,
    color: C::Color,
) -> i32 {
    let mut left = x;
    for letter in text.chars() {
        let glyph = style.font.glyph(letter);
        let s = style.scale;
        for (j, row) in glyph.split('/').enumerate() {
            for (i, _) in row.bytes().enumerate().filter(|(_, b)| *b == b'#') {
                c.fill(
                    Rect::new(left + s * i as i32, y + s * j as i32, s, s),
                    color,
                );
            }
        }
        left += s * (style.font.width(letter) + 1);
    }
    left
}

/// Text in the middle between the left and the right side of the canvas.
pub fn centered<C: Canvas>(c: &mut C, y: i32, style: Style, words: &str, color: C::Color) {
    let x = (c.width() - style.width(words)) / 2;
    text(c, x, y, style, words, color);
}

/// Text that ends at the right side of the canvas.
pub fn right<C: Canvas>(c: &mut C, y: i32, style: Style, words: &str, color: C::Color) {
    let x = c.width() - style.width(words);
    text(c, x, y, style, words, color);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MEDIUM, SMALL};

    fn drawn(w: u16, h: u16, f: impl FnOnce(&mut Mono)) -> Mono {
        let mut m = Mono::new(w, h);
        f(&mut m);
        m
    }

    #[test]
    fn lines_go_in_all_directions() {
        let want = Mono::from_art(&["#....", ".##..", "...##"]);
        assert_eq!(drawn(5, 3, |m| line(m, (0, 0), (4, 2), true)), want);
        let want = Mono::from_art(&["..#", ".#.", "#.."]);
        assert_eq!(drawn(3, 3, |m| line(m, (0, 2), (2, 0), true)), want);
        // From outside to outside.
        let want = Mono::from_art(&["...", "###", "..."]);
        assert_eq!(drawn(3, 3, |m| line(m, (-5, 1), (9, 1), true)), want);
        let want = Mono::from_art(&[".", "#"]);
        assert_eq!(drawn(1, 2, |m| line(m, (0, 1), (0, 1), true)), want);
    }

    #[test]
    fn boxes_and_ellipses_fill_their_place() {
        let want = Mono::from_art(&["####", "#..#", "####"]);
        assert_eq!(drawn(4, 3, |m| frame(m, m.area(), true)), want);
        assert_eq!(
            drawn(4, 3, |m| frame(m, Rect::new(0, 0, 0, 3), true)),
            Mono::new(4, 3)
        );
        let want = Mono::from_art(&[".###.", "#####", "#####", "#####", ".###."]);
        assert_eq!(drawn(5, 5, |m| ellipse(m, m.area(), true)), want);
        let want = Mono::from_art(&["...", ".##", ".##"]);
        assert_eq!(
            drawn(3, 3, |m| m.fill(Rect::new(1, 1, 100, i32::MAX), true)),
            want
        );
    }

    #[test]
    fn text_is_where_it_was_wanted() {
        let small = Style::new(&SMALL);
        let want = Mono::from_art(&["#.#.#", "#.#.#", "###.#", "#.#.#", "#.#.#"]);
        assert_eq!(
            drawn(5, 5, |m| assert_eq!(text(m, 0, 0, small, "HI", true), 6)),
            want
        );
        assert_eq!(small.width("HI"), 5);
        // Twice as large.
        let large = Style::new(&SMALL).times(2);
        let m = drawn(6, 10, |m| centered(m, 0, large, "H", true));
        assert_eq!(
            m.pages().next().unwrap(),
            [0xff, 0xff, 0x30, 0x30, 0xff, 0xff]
        );
        let m = drawn(9, 5, |m| right(m, 0, small, "HI", true));
        assert!(!m.get(3, 0) && m.get(4, 0) && m.get(8, 4));
        assert_eq!(Style::new(&MEDIUM).width(""), 0);
    }

    #[test]
    fn a_stamp_keeps_what_is_under_its_dark_pixels() {
        let small = Mono::from_art(&["#.", ".#"]);
        let m = drawn(2, 2, |m| {
            m.set(1, 0, true);
            stamp(m, 0, 0, &small, true);
            stamp(m, 1, 1, &small, false);
        });
        assert_eq!(m, Mono::from_art(&["##", ".."]));
    }
}
