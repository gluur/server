/// Something to draw on. The type of the colour is open, so that pictures with grey levels or colours can use the same functions later.
///
/// Positions outside are allowed everywhere and draw nothing.
pub trait Canvas {
    type Color: Copy;

    fn width(&self) -> i32;
    fn height(&self) -> i32;
    fn set(&mut self, x: i32, y: i32, color: Self::Color);

    fn area(&self) -> Rect {
        Rect::new(0, 0, self.width(), self.height())
    }

    /// Fills a rectangle. A picture that can do it faster than pixel by pixel has its own.
    fn fill(&mut self, area: Rect, color: Self::Color) {
        let r = area.within(self.area());
        for y in r.y..r.y + r.height {
            for x in r.x..r.x + r.width {
                self.set(x, y, color);
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    /// The part of it that is inside the other one. It can be empty.
    pub fn within(self, other: Rect) -> Rect {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let right = self
            .x
            .saturating_add(self.width)
            .min(other.x.saturating_add(other.width));
        let bottom = self
            .y
            .saturating_add(self.height)
            .min(other.y.saturating_add(other.height));
        Rect::new(
            x,
            y,
            right.saturating_sub(x).max(0),
            bottom.saturating_sub(y).max(0),
        )
    }
}
