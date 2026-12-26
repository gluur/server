//! A small JPEG encoder: baseline, 4:2:0, with the example tables of ITU-T T.81, annex K. Its input has the same form as a video picture, so
//! no colours need to be converted.

/// Three planes in the full range of JPEG. Both chroma planes have half the width and height, rounded up.
pub struct Planes {
    pub width: usize,
    pub height: usize,
    pub y: Vec<u8>,
    pub cb: Vec<u8>,
    pub cr: Vec<u8>,
}

#[rustfmt::skip]
const LUMA: [u8; 64] = [
    16, 11, 10, 16, 24, 40, 51, 61, 12, 12, 14, 19, 26, 58, 60, 55, 14, 13, 16, 24, 40, 57, 69, 56, 14, 17, 22, 29, 51, 87, 80, 62,
    18, 22, 37, 56, 68, 109, 103, 77, 24, 35, 55, 64, 81, 104, 113, 92, 49, 64, 78, 87, 103, 121, 120, 101, 72, 92, 95, 98, 112, 100, 103, 99,
];
#[rustfmt::skip]
const CHROMA: [u8; 64] = [
    17, 18, 24, 47, 99, 99, 99, 99, 18, 21, 26, 66, 99, 99, 99, 99, 24, 26, 56, 99, 99, 99, 99, 99, 47, 66, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
];
/// Where each value of the zigzag is in the block.
#[rustfmt::skip]
const ZIGZAG: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7, 14, 21, 28,
    35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// How many codes there are of each length, and what they mean.
struct Table(&'static [u8; 16], &'static [u8]);

const DC: [Table; 2] = [
    Table(
        &[0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0],
        &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11],
    ),
    Table(
        &[0, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0],
        &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11],
    ),
];
#[rustfmt::skip]
const AC: [Table; 2] = [
    Table(&[0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 0x7d], &[
        0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21, 0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07, 0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xa1, 0x08,
        0x23, 0x42, 0xb1, 0xc1, 0x15, 0x52, 0xd1, 0xf0, 0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0a, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x25, 0x26, 0x27, 0x28,
        0x29, 0x2a, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59,
        0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89,
        0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6,
        0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe1, 0xe2,
        0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa,
    ]),
    Table(&[0, 2, 1, 2, 4, 4, 3, 4, 7, 5, 4, 4, 0, 1, 2, 0x77], &[
        0x00, 0x01, 0x02, 0x03, 0x11, 0x04, 0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51, 0x07, 0x61, 0x71, 0x13, 0x22, 0x32, 0x81, 0x08, 0x14, 0x42, 0x91,
        0xa1, 0xb1, 0xc1, 0x09, 0x23, 0x33, 0x52, 0xf0, 0x15, 0x62, 0x72, 0xd1, 0x0a, 0x16, 0x24, 0x34, 0xe1, 0x25, 0xf1, 0x17, 0x18, 0x19, 0x1a, 0x26,
        0x27, 0x28, 0x29, 0x2a, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58,
        0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87,
        0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4,
        0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda,
        0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa,
    ]),
];

impl Table {
    /// Code and length for each meaning.
    fn codes(&self) -> [(u16, u8); 256] {
        let mut all = [(0, 0); 256];
        let (mut code, mut values) = (0u16, self.1.iter());
        for (length, count) in (1..).zip(self.0) {
            for v in values.by_ref().take((*count).into()) {
                all[usize::from(*v)] = (code, length);
                code += 1;
            }
            code <<= 1;
        }
        all
    }
}

#[derive(Default)]
struct Bits {
    out: Vec<u8>,
    waiting: u32,
    count: u8,
}

impl Bits {
    /// At most 16 bits.
    fn put(&mut self, value: u16, length: u8) {
        self.waiting = self.waiting << length | u32::from(value);
        self.count += length;
        while self.count >= 8 {
            self.count -= 8;
            let byte = (self.waiting >> self.count) as u8;
            self.out.push(byte);
            if byte == 0xff {
                self.out.push(0);
            }
        }
        self.waiting &= (1 << self.count) - 1;
    }
}

/// The number of bits of a value, and these bits.
fn bits(v: i32) -> (u8, u16) {
    let size = (32 - v.unsigned_abs().leading_zeros()) as u8;
    let low = if v < 0 { v - 1 } else { v };
    (size, (low & ((1 << size) - 1)) as u16)
}

/// One of the three colours of the picture.
struct Colour<'a> {
    plane: &'a [u8],
    width: usize,
    height: usize,
    /// One divided by the steps, in the order of the block.
    steps: [f32; 64],
    dc: [(u16, u8); 256],
    ac: [(u16, u8); 256],
    before: i32,
}

impl Colour<'_> {
    /// Writes the block at this place. What is outside the picture repeats its edge.
    fn block(&mut self, x: usize, y: usize, cosines: &[[f32; 8]; 8], out: &mut Bits) {
        let mut rows = [[0f32; 8]; 8];
        for (j, row) in rows.iter_mut().enumerate() {
            let start = (y + j).min(self.height - 1) * self.width;
            let line = &self.plane[start..start + self.width];
            let v: [f32; 8] =
                std::array::from_fn(|i| f32::from(line[(x + i).min(self.width - 1)]) - 128.0);
            *row = std::array::from_fn(|u| (0..8).map(|i| v[i] * cosines[u][i]).sum());
        }
        let mut values = [0i32; 64];
        for v in 0..8 {
            for u in 0..8 {
                let sum: f32 = (0..8).map(|j| rows[j][u] * cosines[v][j]).sum();
                values[8 * v + u] = (sum * self.steps[8 * v + u]).round() as i32;
            }
        }
        let (size, low) = bits(values[0] - self.before);
        self.before = values[0];
        let mut put = |(code, length): (u16, u8), low, size| {
            out.put(code, length);
            out.put(low, size);
        };
        put(self.dc[usize::from(size)], low, size);
        let mut zeros = 0;
        for i in &ZIGZAG[1..] {
            let v = values[usize::from(*i)];
            if v == 0 {
                zeros += 1;
                continue;
            }
            while zeros > 15 {
                put(self.ac[0xf0], 0, 0);
                zeros -= 16;
            }
            // The tables have at most ten bits.
            let (size, low) = bits(v.clamp(-1023, 1023));
            put(self.ac[zeros << 4 | usize::from(size)], low, size);
            zeros = 0;
        }
        if zeros > 0 {
            put(self.ac[0], 0, 0);
        }
    }
}

/// `quality` from 1 to 100, with the usual meaning. `None` if the planes do not have the right size.
pub fn encode(p: &Planes, quality: u8) -> Option<Vec<u8>> {
    let (width, height) = (u16::try_from(p.width).ok()?, u16::try_from(p.height).ok()?);
    let half = (p.width.div_ceil(2), p.height.div_ceil(2));
    let fits = p.y.len() == p.width * p.height
        && [&p.cb, &p.cr].iter().all(|c| c.len() == half.0 * half.1);
    if !fits || width == 0 || height == 0 {
        return None;
    }
    let quality = u32::from(quality.clamp(1, 100));
    let scale = if quality < 50 {
        5000 / quality
    } else {
        200 - 2 * quality
    };
    let steps = |t: &[u8; 64]| t.map(|v| ((u32::from(v) * scale + 50) / 100).clamp(1, 255) as u8);
    let steps = [steps(&LUMA), steps(&CHROMA)];

    let mut out = Bits::default();
    let mut part = |marker: u8, data: &[u8]| {
        out.out.extend_from_slice(&[0xff, marker]);
        out.out
            .extend_from_slice(&(data.len() as u16 + 2).to_be_bytes());
        out.out.extend_from_slice(data);
    };
    // The start of the file, and that these are the colours of JFIF.
    part(0xe0, b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0");
    for (n, s) in (0u8..).zip(&steps) {
        let zigzag = ZIGZAG.map(|i| s[usize::from(i)]);
        part(0xdb, &[&[n][..], &zigzag].concat());
    }
    let ([h1, h2], [w1, w2]) = (height.to_be_bytes(), width.to_be_bytes());
    part(
        0xc0,
        &[8, h1, h2, w1, w2, 3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1],
    );
    for (class, tables) in [(0u8, &DC), (0x10, &AC)] {
        for (n, t) in (0u8..).zip(tables) {
            part(0xc4, &[&[class | n][..], t.0, t.1].concat());
        }
    }
    part(0xda, &[3, 1, 0, 2, 0x11, 3, 0x11, 0, 63, 0]);
    out.out.splice(0..0, [0xff, 0xd8]);

    let cosines: [[f32; 8]; 8] = std::array::from_fn(|u| {
        std::array::from_fn(|i| {
            let first = if u == 0 { 0.5f32.sqrt() } else { 1.0 };
            let angle = (2 * i + 1) as f32 * u as f32 * std::f32::consts::PI / 16.0;
            0.5 * first * angle.cos()
        })
    });
    let colour = |plane, (width, height), n: usize| Colour {
        plane,
        width,
        height,
        steps: steps[n].map(|s| 1.0 / f32::from(s)),
        dc: DC[n].codes(),
        ac: AC[n].codes(),
        before: 0,
    };
    let mut y = colour(&p.y, (p.width, p.height), 0);
    let mut chroma = [colour(&p.cb, half, 1), colour(&p.cr, half, 1)];
    for top in (0..p.height).step_by(16) {
        for left in (0..p.width).step_by(16) {
            for (i, j) in [(0, 0), (8, 0), (0, 8), (8, 8)] {
                y.block(left + i, top + j, &cosines, &mut out);
            }
            for c in &mut chroma {
                c.block(left / 2, top / 2, &cosines, &mut out);
            }
        }
    }
    // The last byte is filled with ones.
    out.put(0x7f, 7);
    out.out.extend_from_slice(&[0xff, 0xd9]);
    Some(out.out)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Width, height and red, green and blue, by a decoder that is not ours.
    pub fn read(jpeg: &[u8]) -> (usize, usize, Vec<u8>) {
        let mut d = jpeg_decoder::Decoder::new(jpeg);
        let data = d.decode().unwrap();
        let i = d.info().unwrap();
        (i.width.into(), i.height.into(), data)
    }

    #[test]
    fn another_decoder_sees_the_same() {
        for (width, height) in [(1usize, 1usize), (16, 16), (17, 9), (200, 133)] {
            let half = width.div_ceil(2) * height.div_ceil(2);
            // Grey that rises, and hard edges as in text.
            let y: Vec<u8> = (0..width * height)
                .map(|i| {
                    if i % width > 100 {
                        [0, 255][i / 3 % 2]
                    } else {
                        (i % width * 2) as u8
                    }
                })
                .collect();
            let p = Planes {
                width,
                height,
                y: y.clone(),
                cb: vec![128; half],
                cr: vec![128; half],
            };
            let (w, h, rgb) = read(&encode(&p, 95).unwrap());
            assert_eq!((w, h), (width, height));
            for (i, (want, got)) in y.iter().zip(rgb.as_chunks::<3>().0).enumerate() {
                assert!(
                    got.iter().all(|g| g.abs_diff(*want) < 24),
                    "{width}x{height} at {i}: {want} {got:?}"
                );
            }
        }
    }

    #[test]
    fn colours_and_noise() {
        // Red, as JFIF writes it.
        let p = |y, cb, cr| Planes {
            width: 40,
            height: 24,
            y: vec![y; 960],
            cb: vec![cb; 240],
            cr: vec![cr; 240],
        };
        let (.., rgb) = read(&encode(&p(76, 85, 255), 80).unwrap());
        assert!(
            rgb.as_chunks::<3>()
                .0
                .iter()
                .all(|[r, g, b]| *r > 245 && *g < 10 && *b < 10)
        );
        // The largest values that there can be, at the best quality.
        let mut noise = p(0, 0, 0);
        let mut n = 1u32;
        for v in [&mut noise.y, &mut noise.cb, &mut noise.cr]
            .into_iter()
            .flatten()
        {
            n = n.wrapping_mul(1_103_515_245).wrapping_add(12345);
            *v = if n >> 16 & 1 == 1 { 255 } else { 0 };
        }
        for quality in [0, 1, 50, 100, 255] {
            assert_eq!(read(&encode(&noise, quality).unwrap()).0, 40);
        }
        noise.y.pop();
        assert!(encode(&noise, 80).is_none());
        assert!(
            encode(
                &Planes {
                    width: 0,
                    height: 0,
                    y: vec![],
                    cb: vec![],
                    cr: vec![]
                },
                80
            )
            .is_none()
        );
    }
}
