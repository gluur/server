/// How the picture is turned on the glass, clockwise. The same as the numbers 0, 90, 180 and 270 of LVGL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Turn {
    No,
    Quarter,
    Half,
    ThreeQuarters,
}

impl Turn {
    /// The place in the picture for a place on the glass, which has this size.
    pub fn point(self, (x, y): (i32, i32), (width, height): (i32, i32)) -> (i32, i32) {
        match self {
            Turn::No => (x, y),
            Turn::Quarter => (height - 1 - y, x),
            Turn::Half => (width - 1 - x, height - 1 - y),
            Turn::ThreeQuarters => (y, width - 1 - x),
        }
    }

    pub fn upside_down(self) -> Self {
        match self {
            Turn::No => Turn::Half,
            Turn::Quarter => Turn::ThreeQuarters,
            Turn::Half => Turn::No,
            Turn::ThreeQuarters => Turn::Quarter,
        }
    }

    /// So many quarters clockwise, for somebody who looks at it.
    pub fn clockwise(quarters: u8) -> Self {
        match quarters % 4 {
            0 => Turn::No,
            1 => Turn::ThreeQuarters,
            2 => Turn::Half,
            _ => Turn::Quarter,
        }
    }

    /// The size of a picture for a glass with this size.
    pub fn size(self, (width, height): (u16, u16)) -> (u16, u16) {
        if self.swaps() {
            (height, width)
        } else {
            (width, height)
        }
    }

    pub(crate) fn swaps(self) -> bool {
        matches!(self, Turn::Quarter | Turn::ThreeQuarters)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Canvas, Mono};

    #[test]
    fn a_quarter_clockwise_moves_the_first_corner_to_the_right() {
        let art = Mono::from_art(&["#..", "#.."]);
        for (quarters, wanted) in [
            (0, vec!["#..", "#.."]),
            (1, vec!["##", "..", ".."]),
            (2, vec!["..#", "..#"]),
            (3, vec!["..", "..", "##"]),
            (4, vec!["#..", "#.."]),
        ] {
            let turned = art.turned(Turn::clockwise(quarters));
            assert!(turned == Mono::from_art(&wanted), "{quarters}");
        }
        assert_eq!(Turn::clockwise(1).size((3, 2)), (2, 3));
        assert_eq!(art.width(), 3);
    }
}
