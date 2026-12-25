//! From nanokvm-libkvm (MIT, see LICENSE-MIT).
//!
//! Planar YUV 4:2:0 picture (BT.601, limited range) used by every stage.

/// Planar 4:2:0 picture with tightly packed planes. Width and height are
/// even, so the chroma planes are exactly `width/2 x height/2`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Yuv420 {
    pub width: usize,
    pub height: usize,
    pub y: Vec<u8>,
    pub u: Vec<u8>,
    pub v: Vec<u8>,
}

impl Yuv420 {
    /// A black picture. `width` and `height` must be even and non-zero.
    pub fn new(width: usize, height: usize) -> Yuv420 {
        assert!(width > 0 && height > 0 && width % 2 == 0 && height % 2 == 0);
        Yuv420 {
            width,
            height,
            y: vec![16; width * height],
            u: vec![128; width * height / 4],
            v: vec![128; width * height / 4],
        }
    }

    pub fn chroma_width(&self) -> usize {
        self.width / 2
    }

    pub fn chroma_height(&self) -> usize {
        self.height / 2
    }

    /// Fill the rectangle `[x0,x1) x [y0,y1)` (luma coordinates, all even,
    /// clipped to the picture) with one colour.
    pub fn fill_rect(&mut self, x0: usize, y0: usize, x1: usize, y1: usize, c: (u8, u8, u8)) {
        let x1 = x1.min(self.width);
        let y1 = y1.min(self.height);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let w = self.width;
        for row in y0..y1 {
            self.y[row * w + x0..row * w + x1].fill(c.0);
        }
        let cw = w / 2;
        for row in y0 / 2..y1.div_ceil(2) {
            self.u[row * cw + x0 / 2..row * cw + x1.div_ceil(2)].fill(c.1);
            self.v[row * cw + x0 / 2..row * cw + x1.div_ceil(2)].fill(c.2);
        }
    }
}

/// RGB to YCbCr, BT.601, limited range (Y 16..235, Cb/Cr 16..240).
/// Never yields a zero sample.
pub fn rgb_to_yuv(r: i32, g: i32, b: i32) -> (u8, u8, u8) {
    let y = 16 + ((66 * r + 129 * g + 25 * b + 128) >> 8);
    let u = 128 + ((-38 * r - 74 * g + 112 * b + 128) >> 8);
    let v = 128 + ((112 * r - 94 * g - 18 * b + 128) >> 8);
    (y as u8, u as u8, v as u8)
}
