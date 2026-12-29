//! Pictures in memory: from what a device gives to what an encoder takes, brightness first, then both colours at half the width and height.

use zune_core::bytestream::ZCursor;
use zune_core::options::DecoderOptions;
use zune_jpeg::JpegDecoder;

use crate::node::{Code, Format};
use gluur_core::video::{Colours, Small};

/// A picture in the format `YU12`, without room between the lines. Both sides are even.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Yuv {
    pub width: usize,
    pub height: usize,
    pub data: Vec<u8>,
}

/// A small copy of a picture from a device. It reads only what it needs, because the memory of an input has no cache: on the RV1106 each
/// read takes about 0.2 us. `None` if there is too little data, or the format is another one.
pub fn small(from: &[u8], f: &Format, room: (u16, u16)) -> Option<Small> {
    let (w, h, stride) = (
        f.width as usize & !1,
        f.height as usize & !1,
        f.stride as usize,
    );
    let colours = colours(f);
    match f.code {
        Code::UYVY | Code::YUYV if stride >= 2 * w && from.len() >= stride * h => {
            // The places of brightness, blue and red.
            let [y, u, v] = if f.code == Code::UYVY {
                [1, 0, 2]
            } else {
                [0, 1, 3]
            };
            let dots = from.as_chunks::<4>().0;
            // Lines begin at whole dots, or this is no format that we know.
            stride.is_multiple_of(4).then_some(())?;
            Small::make((w, h), room, colours, |x, line| {
                let p = dots[(line * stride + 2 * x) / 4];
                [p[y], p[u], p[v]]
            })
        }
        Code::NV12 if stride >= w => {
            let below = stride * f.height as usize;
            if from.len() < below + stride * (h / 2) {
                return None;
            }
            Small::make((w, h), room, colours, |x, line| {
                let c = below + line / 2 * stride + x;
                [from[line * stride + x], from[c], from[c + 1]]
            })
        }
        _ => None,
    }
}

/// What the numbers of a picture mean. If nobody says it, pictures from 720 lines on are as for HDTV.
pub fn colours(f: &Format) -> Colours {
    let [space, matrix, range, _] = f.colours;
    Colours {
        new: match (matrix, space) {
            (1, _) => false,
            (2, _) | (0, 3) => true,
            _ => f.height >= 720,
        },
        full: range == 1,
    }
}

/// A place in a list, for the borrow of three parts at once.
type Parts<'a> = (&'a mut [u8], &'a mut [u8], &'a mut [u8]);

impl Yuv {
    pub fn new(width: usize, height: usize) -> Self {
        let (width, height) = (width & !1, height & !1);
        let mut data = vec![16; width * height];
        data.resize(width * height * 3 / 2, 128);
        Yuv {
            width,
            height,
            data,
        }
    }

    pub fn parts(&self) -> (&[u8], &[u8], &[u8]) {
        let (y, colours) = self.data.split_at(self.width * self.height);
        let (u, v) = colours.split_at(colours.len() / 2);
        (y, u, v)
    }

    fn parts_mut(&mut self) -> Parts<'_> {
        let (y, colours) = self.data.split_at_mut(self.width * self.height);
        let (u, v) = colours.split_at_mut(colours.len() / 2);
        (y, u, v)
    }

    /// Fills it from a picture of a device. `false` if there is too little data, or the format is another one.
    pub fn fill(&mut self, from: &[u8], f: &Format) -> bool {
        let (width, height, stride) = (self.width, self.height, f.stride as usize);
        let (w, h) = (f.width as usize, f.height as usize);
        if w < width || h < height || width == 0 || height == 0 {
            return false;
        }
        let half = stride / 2;
        let (line, all) = match f.code {
            Code::UYVY | Code::YUYV => (2 * w, stride * (height - 1) + 2 * width),
            Code::NV12 => (w, stride * h + stride * (height / 2 - 1) + width),
            Code::YU12 => (
                w,
                stride * h + half * (h / 2) + half * (height / 2 - 1) + width / 2,
            ),
            _ => return false,
        };
        if stride < line || from.len() < all {
            return false;
        }
        let (y, u, v) = self.parts_mut();
        let colours = u
            .chunks_exact_mut(width / 2)
            .zip(v.chunks_exact_mut(width / 2));
        match f.code {
            Code::UYVY | Code::YUYV => {
                let (light, blue) = if f.code == Code::UYVY { (1, 0) } else { (0, 1) };
                let pairs = y.chunks_exact_mut(2 * width).zip(colours);
                for ((y, (u, v)), from) in pairs.zip(from.chunks(2 * stride)) {
                    let (first, second) = (&from[..2 * width], &from[stride..][..2 * width]);
                    let (y1, y2) = y.split_at_mut(width);
                    for (y, from) in [(y1, first), (y2, second)] {
                        for (y, p) in y
                            .as_chunks_mut::<2>()
                            .0
                            .iter_mut()
                            .zip(from.as_chunks::<4>().0)
                        {
                            (y[0], y[1]) = (p[light], p[light + 2]);
                        }
                    }
                    let four = first
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .zip(second.as_chunks::<4>().0);
                    for ((u, v), (a, b)) in u.iter_mut().zip(v).zip(four) {
                        *u = mean(a[blue], b[blue]);
                        *v = mean(a[blue + 2], b[blue + 2]);
                    }
                }
            }
            _ => {
                for (y, from) in y.chunks_exact_mut(width).zip(from.chunks(stride)) {
                    y.copy_from_slice(&from[..width]);
                }
                let from = &from[stride * h..];
                if f.code == Code::NV12 {
                    for ((u, v), from) in colours.zip(from.chunks(stride)) {
                        for ((u, v), p) in u.iter_mut().zip(v).zip(from.as_chunks::<2>().0) {
                            (*u, *v) = (p[0], p[1]);
                        }
                    }
                } else {
                    let red = &from[half * (h / 2)..];
                    for ((u, v), (a, b)) in colours.zip(from.chunks(half).zip(red.chunks(half))) {
                        u.copy_from_slice(&a[..width / 2]);
                        v.copy_from_slice(&b[..width / 2]);
                    }
                }
            }
        }
        true
    }

    /// A small copy for the screen on the device.
    pub fn small(&self, room: (u16, u16), colours: Colours) -> Option<Small> {
        let (y, u, v) = self.parts();
        let w = self.width;
        Small::make((w, self.height), room, colours, |x, line| {
            let c = line / 2 * (w / 2) + x / 2;
            [y[line * w + x], u[c], v[c]]
        })
    }

    /// Writes it into a buffer of an encoder, which may want room behind each line and more lines. `false` if it does not fit.
    pub fn write(&self, to: &mut [u8], f: &Format) -> bool {
        let (stride, lines) = (f.stride as usize, f.height as usize);
        let all = stride * lines + 2 * (stride / 2) * (lines / 2);
        let known = matches!(f.code, Code::YU12 | Code::NV12);
        let fits = known && stride >= self.width && lines >= self.height;
        if !fits || to.len() < all {
            return false;
        }
        let (y, u, v) = self.parts();
        let (light, colours) = to.split_at_mut(stride * lines);
        if f.code == Code::NV12 {
            copy_lines(light, stride, y, self.width, self.width);
            let half = self.width / 2;
            let from = u.chunks_exact(half).zip(v.chunks_exact(half));
            for (to, (u, v)) in colours.chunks_mut(stride).zip(from) {
                for (to, (u, v)) in to.as_chunks_mut::<2>().0.iter_mut().zip(u.iter().zip(v)) {
                    *to = [*u, *v];
                }
            }
            return true;
        }
        let (blue, red) = colours.split_at_mut(stride / 2 * (lines / 2));
        for (to, from, stride, width) in [
            (light, y, stride, self.width),
            (blue, u, stride / 2, self.width / 2),
            (red, v, stride / 2, self.width / 2),
        ] {
            copy_lines(to, stride, from, width, width);
        }
        true
    }
}

fn mean(a: u8, b: u8) -> u8 {
    (u16::from(a) + u16::from(b)).div_ceil(2) as u8
}

fn copy_lines(to: &mut [u8], to_stride: usize, from: &[u8], from_stride: usize, length: usize) {
    for (to, from) in to.chunks_mut(to_stride).zip(from.chunks(from_stride)) {
        to[..length].copy_from_slice(&from[..length]);
    }
}

/// Copies a picture with both colours beside the brightness (`UYVY`, `YUYV`) into a buffer with other room behind each line.
pub fn copy_packed(from: &[u8], f: &Format, to: &mut [u8], t: &Format) -> bool {
    let line = 2 * f.width as usize;
    let lines = f.height as usize;
    let fits = |b: &[u8], f: &Format| {
        let stride = f.stride as usize;
        stride >= line && lines > 0 && b.len() >= stride * (lines - 1) + line
    };
    let same = f.code == t.code && matches!(f.code, Code::UYVY | Code::YUYV);
    if !same || t.height < f.height || !fits(from, f) || !fits(to, t) {
        return false;
    }
    let (a, b) = (f.stride as usize, t.stride as usize);
    let from = &from[..a * (lines - 1) + line];
    copy_lines(to, b, from, a, line);
    true
}

/// Decodes the pictures of a capture stick that sends each one as a JPEG.
pub struct Jpeg {
    planes: [Vec<u8>; 3],
    /// A JPEG uses all values from 0 to 255, a video only 16 to 235 for the brightness and 16 to 240 for the colours.
    light: [u8; 256],
    colour: [u8; 256],
}

impl Default for Jpeg {
    fn default() -> Self {
        let scaled = |v: usize, range: usize| 16 + ((v * range + 127) / 255) as u8;
        Jpeg {
            planes: Default::default(),
            light: std::array::from_fn(|v| scaled(v, 219)),
            colour: std::array::from_fn(|v| scaled(v, 224)),
        }
    }
}

impl Jpeg {
    /// The error is a text for the log. The picture then has any content.
    pub fn decode(&mut self, data: &[u8], to: &mut Yuv) -> Result<(), String> {
        // A size that a stick makes up must not cost memory.
        let options = DecoderOptions::default()
            .set_max_width(to.width + 1)
            .set_max_height(to.height + 1);
        let mut d = JpegDecoder::new_with_options(ZCursor::new(data), options);
        d.decode_headers().map_err(|e| e.to_string())?;
        let mut raw = d.raw_output();
        let layout = raw.layout().ok_or("no picture")?;
        if raw.num_components() != Some(3) {
            return Err("not three colours".into());
        }
        for (plane, l) in self.planes.iter_mut().zip(&layout) {
            plane.resize(l.byte_size, 0);
        }
        let [a, b, c] = &mut self.planes;
        raw.decode_into_planes(&mut [a, b, c])
            .map_err(|e| e.to_string())?;
        let [y, u, v] = [layout[0], layout[1], layout[2]];
        let (width, height) = (to.width, to.height);
        if y.width < width || y.height < height {
            return Err(format!("only {}x{}", y.width, y.height));
        }
        // How many values of a colour make up one of ours, across and down. All common kinds are among these.
        let step = |c: &zune_jpeg::PlaneInfo| {
            let of = |whole: usize, part: usize| match (whole.div_ceil(2) == part, whole == part) {
                (true, _) => Some(1),
                (_, true) => Some(2),
                _ => None,
            };
            of(y.width, c.width).zip(of(y.height, c.height))
        };
        let steps = step(&u)
            .zip(step(&v))
            .ok_or("an unusual size of the colours")?;
        let (light, colour) = (&self.light, &self.colour);
        let parts = to.parts_mut();
        for (to, from) in parts
            .0
            .chunks_exact_mut(width)
            .zip(self.planes[0].chunks(y.stride))
        {
            for (to, from) in to.iter_mut().zip(from) {
                *to = light[usize::from(*from)];
            }
        }
        for (to, from, stride, (across, down)) in [
            (parts.1, &self.planes[1], u.stride, steps.0),
            (parts.2, &self.planes[2], v.stride, steps.1),
        ] {
            for (to, from) in to
                .chunks_exact_mut(width / 2)
                .zip(from.chunks(stride * down))
            {
                let second = if down == 2 && from.len() > stride {
                    stride
                } else {
                    0
                };
                let (a, b) = (&from[..stride], &from[second..]);
                for (to, (a, b)) in to.iter_mut().zip(a.chunks(across).zip(b.chunks(across))) {
                    *to = colour
                        [usize::from(mean(mean(a[0], a[across - 1]), mean(b[0], b[across - 1])))];
                }
            }
        }
        Ok(())
    }
}
