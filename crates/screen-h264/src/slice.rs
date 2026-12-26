//! One slice: rows of blocks that a decoder can read without the other rows of the same picture.
use crate::picture::{Picture, STRIPS};
use crate::{HALF_SHARP, READABLE, SHARP};
use rusty_h264_common::cavlc::{encode_residual_block, scan_4x4_ac, scan_4x4_dcac, write_cbp_inter};
use rusty_h264_common::predict::{chroma8x8_dc, chroma_qp, luma16x16_dc, nc_from_neighbors};
use rusty_h264_common::transform as t;
use rusty_h264_common::BitWriter;

/// The order of the 4x4 parts of a block in the stream.
const ORDER: [(usize, usize); 16] = [
    (0, 0),
    (1, 0),
    (0, 1),
    (1, 1),
    (2, 0),
    (3, 0),
    (2, 1),
    (3, 1),
    (0, 2),
    (1, 2),
    (0, 3),
    (1, 3),
    (2, 2),
    (3, 2),
    (2, 3),
    (3, 3),
];

/// Where a block came from, in whole pixels.
type Move = (i32, i32);

/// What later blocks need to know about an earlier one.
#[derive(Clone, Copy, Default)]
struct Neighbor {
    /// `None`: not taken from the last picture.
    moved: Option<Move>,
    /// Numbers of coefficients in the lowest row and the right column.
    luma: ([u8; 4], [u8; 4]),
    chroma: [([u8; 2], [u8; 2]); 2],
}

pub struct SliceResult {
    pub data: Vec<u8>,
    /// Bits of blocks that changed. The rest made the picture sharper.
    pub changed_bits: usize,
}

pub struct Slice<'a> {
    source: &'a Picture,
    before: &'a Picture,
    changed: &'a [bool],
    now: [&'a mut [u8]; 3],
    quality: &'a mut [u8],
    wide: usize,
    row: usize,
    complete: bool,
    quantizer: u8,
    /// The quantizer that the decoder has at this place.
    last: u8,
    moves: [i32; STRIPS],
    spare: usize,
    sharpen_to: u8,
    w: BitWriter,
    skipped: u32,
    above: Vec<Neighbor>,
    corner: Neighbor,
    left: Neighbor,
    changed_bits: usize,
}

impl<'a> Slice<'a> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        source: &'a Picture,
        before: &'a Picture,
        changed: &'a [bool],
        now: [&'a mut [u8]; 3],
        quality: &'a mut [u8],
        wide: usize,
        row: usize,
        complete: bool,
        quantizer: u8,
        moves: [i32; STRIPS],
        spare: usize,
        w: BitWriter,
    ) -> Self {
        // In steps, so that no part of the screen has to wait long for the first of them. A step is left out if
        // it would take less than half of what is left now.
        let here = &changed[row * wide..][..quality.len()];
        let long = |to: u8, bits: usize| {
            let worse = |(q, changed): &(&u8, &bool)| !**changed && **q > to + 3;
            quality.iter().zip(here).filter(worse).count() * bits > spare / 2
        };
        let sharpen_to = if long(READABLE, 200) {
            READABLE
        } else if long(HALF_SHARP, 400) {
            HALF_SHARP
        } else {
            SHARP
        };
        Slice {
            source,
            before,
            changed,
            now,
            quality,
            wide,
            row,
            complete,
            quantizer,
            last: quantizer,
            moves,
            spare,
            sharpen_to,
            w,
            skipped: 0,
            above: vec![Neighbor::default(); wide],
            corner: Neighbor::default(),
            left: Neighbor::default(),
            changed_bits: 0,
        }
    }

    pub fn run(mut self) -> SliceResult {
        let mut sharpened = 0;
        for i in 0..self.quality.len() {
            let (x, y) = (i % self.wide, i / self.wide);
            if x == 0 {
                self.left = Neighbor::default();
                self.corner = Neighbor::default();
            }
            let start = self.w.bit_len();
            let changed = self.changed[self.row * self.wide + i];
            let next = if self.complete {
                self.quality[i] = self.quantizer;
                self.edges(x, y, self.quantizer)
            } else if changed {
                self.quality[i] = self.quantizer;
                self.block(x, y)
            } else if self.quality[i] > self.sharpen_to && sharpened < self.spare {
                self.quality[i] = self.sharpen_to;
                self.moved(x, y, (0, 0), self.sharpen_to, false)
            } else {
                self.moved(x, y, (0, 0), self.quantizer, true)
            };
            let bits = self.w.bit_len() - start;
            if changed || self.complete {
                self.changed_bits += bits
            } else {
                sharpened += bits
            }
            self.corner = std::mem::replace(&mut self.above[x], next);
            self.left = next;
        }
        if self.skipped > 0 {
            self.w.write_ue(self.skipped);
        }
        self.w.rbsp_trailing_bits();
        SliceResult {
            data: self.w.into_bytes(),
            changed_bits: self.changed_bits,
        }
    }

    /// The difference to a place in the last picture. `None` if that is not completely inside.
    fn distance(&self, x: usize, y: usize, m: Move) -> Option<u32> {
        let wide = self.source.width;
        let (fx, fy) = (x as i32 * 16 + m.0, (self.row + y) as i32 * 16 + m.1);
        if fx < 0 || fy < 0 || fx as usize + 16 > wide || fy as usize + 16 > self.source.height {
            return None;
        }
        let a = self.source.y[(self.row + y) * 16 * wide + x * 16..].chunks(wide);
        let b = self.before.y[fy as usize * wide + fx as usize..].chunks(wide);
        Some(
            a.zip(b)
                .take(16)
                .map(|(a, b)| difference(first(a), first(b)))
                .sum(),
        )
    }

    fn block(&mut self, x: usize, y: usize) -> Neighbor {
        let mut best = ((0, 0), self.distance(x, y, (0, 0)).unwrap_or(u32::MAX));
        let strip = self.moves[x * STRIPS / self.wide];
        let tries = [
            (0, strip),
            self.expected(x, y),
            self.left.moved.unwrap_or_default(),
            self.above[x].moved.unwrap_or_default(),
        ];
        for (i, m) in tries.iter().enumerate() {
            if best.1 > 128 && *m != (0, 0) && !tries[..i].contains(m) {
                if let Some(d) = self.distance(x, y, *m).filter(|d| d + 32 < best.1) {
                    best = (*m, d);
                }
            }
        }
        let mut step = 2;
        for _ in 0..16 {
            if best.1 < 768 || step == 0 {
                break;
            }
            let from = best.0;
            for (dx, dy) in [(step, 0), (-step, 0), (0, step), (0, -step)] {
                let m = (from.0 + dx, from.1 + dy);
                if let Some(d) = self.distance(x, y, m).filter(|d| *d < best.1) {
                    best = (m, d);
                }
            }
            if best.0 == from {
                step /= 2;
            }
        }
        if best.1 > 1024 && self.edge_mode(x, y).1 + 256 < best.1 {
            return self.edges(x, y, self.quantizer);
        }
        self.moved(x, y, best.0, self.quantizer, false)
    }

    /// The movement that the decoder expects here.
    fn expected(&self, x: usize, y: usize) -> Move {
        let a = (x > 0).then_some(self.left.moved);
        let b = (y > 0).then(|| self.above[x].moved);
        let c = if y > 0 && x + 1 < self.wide {
            Some(self.above[x + 1].moved)
        } else {
            (y > 0 && x > 0).then_some(self.corner.moved)
        };
        if b.is_none() && c.is_none() {
            return a.flatten().unwrap_or_default();
        }
        let all = [a.flatten(), b.flatten(), c.flatten()];
        let mut known = all.iter().flatten();
        if let (Some(only), None) = (known.next(), known.next()) {
            return *only;
        }
        let [a, b, c] = all.map(Option::unwrap_or_default);
        (middle(a.0, b.0, c.0), middle(a.1, b.1, c.1))
    }

    /// The movement of a block of which nothing is sent.
    fn expected_if_skipped(&self, x: usize, y: usize) -> Move {
        let still = Some((0, 0));
        if x == 0 || y == 0 || self.left.moved == still || self.above[x].moved == still {
            return (0, 0);
        }
        self.expected(x, y)
    }

    /// A block taken from the last picture, with what differs unless `as_it_was`.
    fn moved(&mut self, x: usize, y: usize, m: Move, q: u8, as_it_was: bool) -> Neighbor {
        let mut next = Neighbor {
            moved: Some(m),
            ..Default::default()
        };
        let mut luma = [[0; 16]; 16];
        let mut used = 0;
        let base = self.copy(x, y, m);
        let mut chroma = Chroma::default();
        if !as_it_was {
            let width = self.source.width;
            let from = &self.source.y[(self.row + y) * 16 * width + x * 16..];
            for (i, &(bx, by)) in ORDER.iter().enumerate() {
                let rest = rest(
                    &from[by * 4 * width + bx * 4..],
                    width,
                    &self.now[0][base + by * 4 * width + bx * 4..],
                    width,
                );
                if small(&rest, q) {
                    continue;
                }
                let levels = t::forward_quant(&rest, q, false);
                if levels != [0; 16] {
                    luma[i] = levels;
                    used |= 1 << (i / 4);
                }
            }
            for (i, &(bx, by)) in ORDER.iter().enumerate() {
                if luma[i] != [0; 16] {
                    add(
                        &mut self.now[0][base + by * 4 * width + bx * 4..],
                        width,
                        &t::inverse_quant(&luma[i], q),
                    );
                }
            }
            chroma = self.chroma(x, y, q, false);
        }
        let cbp = used | chroma.kind << 4;
        if cbp == 0 && m == self.expected_if_skipped(x, y) {
            self.skipped += 1;
            return next;
        }
        self.w.write_ue(self.skipped);
        self.skipped = 0;
        self.w.write_ue(0);
        let e = self.expected(x, y);
        self.w.write_se((m.0 - e.0) * 4);
        self.w.write_se((m.1 - e.1) * 4);
        write_cbp_inter(&mut self.w, cbp);
        if cbp != 0 {
            self.quantizer_change(q);
            let mut counts = [[0; 4]; 4];
            for (i, &(bx, by)) in ORDER.iter().enumerate() {
                if used >> (i / 4) & 1 == 1 {
                    let nc = self.luma_context(&counts, x, y, bx, by);
                    counts[by][bx] =
                        encode_residual_block(&mut self.w, &scan_4x4_dcac(&luma[i]), 16, nc) as u8;
                }
            }
            next.luma = (counts[3], counts.map(|r| r[3]));
            next.chroma = self.write_chroma(x, y, &chroma);
        }
        next
    }

    /// Copies a block of the last picture, and returns where it is in `now`.
    fn copy(&mut self, x: usize, y: usize, m: Move) -> usize {
        let wide = self.source.width;
        let base = y * 16 * wide + x * 16;
        let at = ((self.row + y) as i32 * 16 + m.1) as usize * wide + (x as i32 * 16 + m.0) as usize;
        for l in 0..16 {
            let from: &[u8; 16] = first(&self.before.y[at + l * wide..]);
            self.now[0][base + l * wide..][..16].copy_from_slice(from);
        }
        let half = wide / 2;
        let (cx, cy) = (x as i32 * 8 + (m.0 >> 1), (self.row + y) as i32 * 8 + (m.1 >> 1));
        let (dx, dy) = ((m.0 & 1) as usize, (m.1 & 1) as usize);
        for (from, to) in [&self.before.u, &self.before.v]
            .into_iter()
            .zip(&mut self.now[1..])
        {
            let to = &mut to[y * 8 * half + x * 8..];
            let at = cy as usize * half + cx as usize;
            for l in 0..8 {
                let to = &mut to[l * half..][..8];
                if (dx, dy) == (0, 0) {
                    to.copy_from_slice(&from[at + l * half..][..8]);
                    continue;
                }
                // An odd movement is half a pixel of color.
                for (c, to) in to.iter_mut().enumerate() {
                    let a = at + l * half + c;
                    let sum = from[a] as u32
                        + from[a + dx] as u32
                        + from[a + dy * half] as u32
                        + from[a + dy * half + dx] as u32;
                    *to = ((sum + 2) >> 2) as u8;
                }
            }
        }
        base
    }

    fn quantizer_change(&mut self, q: u8) {
        self.w.write_se(q as i32 - self.last as i32);
        self.last = q;
    }

    fn luma_context(&self, counts: &[[u8; 4]; 4], x: usize, y: usize, bx: usize, by: usize) -> i32 {
        let a = if bx > 0 {
            Some(counts[by][bx - 1])
        } else {
            (x > 0).then_some(self.left.luma.1[by])
        };
        let b = if by > 0 {
            Some(counts[by - 1][bx])
        } else {
            (y > 0).then(|| self.above[x].luma.0[bx])
        };
        nc_from_neighbors(a, b)
    }

    /// The pixels above and to the left, as far as this slice has them.
    fn border<const N: usize>(&self, plane: usize, x: usize, y: usize) -> (Option<[u8; N]>, Option<[u8; N]>) {
        let wide = self.wide * N;
        let p = &self.now[plane];
        let base = y * N * wide + x * N;
        (
            (y > 0).then(|| *first(&p[base - wide..])),
            (x > 0).then(|| std::array::from_fn(|l| p[base + l * wide - 1])),
        )
    }

    /// The best way to continue the edges, 0: down, 1: to the right, 2: the mean, and its difference.
    fn edge_mode(&self, x: usize, y: usize) -> (u32, u32, [u8; 256]) {
        let (top, left) = self.border::<16>(0, x, y);
        let dc = luma16x16_dc(
            top.is_some(),
            left.is_some(),
            &top.unwrap_or([0; 16]),
            &left.unwrap_or([0; 16]),
        );
        let wide = self.source.width;
        let from = &self.source.y[(self.row + y) * 16 * wide + x * 16..];
        let rate = |p: &dyn Fn(usize) -> [u8; 16]| {
            (0..16)
                .map(|l| difference(first(&from[l * wide..]), &p(l)))
                .sum::<u32>()
        };
        let mut best = (2, rate(&|_| [dc; 16]));
        if let Some(top) = top {
            let d = rate(&|_| top);
            if d < best.1 {
                best = (0, d)
            }
        }
        if let Some(left) = left {
            let d = rate(&|l| [left[l]; 16]);
            if d < best.1 {
                best = (1, d)
            }
        }
        let mut p = [dc; 256];
        for (l, line) in p.as_chunks_mut::<16>().0.iter_mut().enumerate() {
            match (best.0, top, left) {
                (0, Some(top), _) => line.copy_from_slice(&top),
                (1, _, Some(left)) => line.fill(left[l]),
                _ => {}
            }
        }
        (best.0, best.1, p)
    }

    /// A new block that continues its edges.
    fn edges(&mut self, x: usize, y: usize, q: u8) -> Neighbor {
        let (mode, _, guess) = self.edge_mode(x, y);
        let wide = self.source.width;
        let base = y * 16 * wide + x * 16;
        let from = &self.source.y[(self.row + y) * 16 * wide + x * 16..];
        let mut dc = [0; 16];
        let mut ac = [[0; 16]; 16];
        let mut any = false;
        for (i, &(bx, by)) in ORDER.iter().enumerate() {
            let c = t::forward_core(&rest(
                &from[by * 4 * wide + bx * 4..],
                wide,
                &guess[by * 64 + bx * 4..],
                16,
            ));
            dc[by * 4 + bx] = c[0];
            let mut levels = t::quantize(&c, q, 3);
            levels[0] = 0;
            any |= levels != [0; 16];
            ac[i] = levels;
        }
        let dc = t::forward_quant_luma_dc(&dc, q, true);
        let back = t::inverse_quant_luma_dc(&dc, q);
        for (l, line) in guess.as_chunks::<16>().0.iter().enumerate() {
            self.now[0][base + l * wide..][..16].copy_from_slice(line);
        }
        for (i, &(bx, by)) in ORDER.iter().enumerate() {
            let mut c = t::dequantize(&ac[i], q);
            c[0] = back[by * 4 + bx];
            if c != [0; 16] {
                add(
                    &mut self.now[0][base + by * 4 * wide + bx * 4..],
                    wide,
                    &t::inverse_core(&c),
                );
            }
        }
        for plane in 1..3 {
            let (top, left) = self.border::<8>(plane, x, y);
            let guess = chroma8x8_dc(
                top.is_some(),
                left.is_some(),
                &top.unwrap_or([0; 8]),
                &left.unwrap_or([0; 8]),
            );
            for (l, line) in guess.as_chunks::<8>().0.iter().enumerate() {
                self.now[plane][(y * 8 + l) * wide / 2 + x * 8..][..8].copy_from_slice(line);
            }
        }
        let chroma = self.chroma(x, y, q, true);
        if !self.complete {
            self.w.write_ue(self.skipped);
            self.skipped = 0;
        }
        self.w
            .write_ue(if self.complete { 1 } else { 6 } + mode + 4 * chroma.kind + if any { 12 } else { 0 });
        self.w.write_ue(0);
        self.quantizer_change(q);
        let mut counts = [[0; 4]; 4];
        let nc = self.luma_context(&counts, x, y, 0, 0);
        encode_residual_block(&mut self.w, &scan_4x4_dcac(&dc), 16, nc);
        if any {
            for (i, &(bx, by)) in ORDER.iter().enumerate() {
                let nc = self.luma_context(&counts, x, y, bx, by);
                counts[by][bx] = encode_residual_block(&mut self.w, &scan_4x4_ac(&ac[i]), 15, nc) as u8;
            }
        }
        let chroma = self.write_chroma(x, y, &chroma);
        Neighbor {
            moved: None,
            luma: (counts[3], counts.map(|r| r[3])),
            chroma,
        }
    }

    /// What differs in color from the guess in `now`, which it also corrects.
    fn chroma(&mut self, x: usize, y: usize, q: u8, new: bool) -> Chroma {
        let q = chroma_qp(q);
        let wide = self.source.width / 2;
        let mut out = Chroma::default();
        for (i, from) in [&self.source.u, &self.source.v].into_iter().enumerate() {
            let from = &from[(self.row + y) * 8 * wide + x * 8..];
            let to = &mut self.now[i + 1][y * 8 * wide + x * 8..];
            if (0..8).all(|l| from[l * wide..][..8] == to[l * wide..][..8]) {
                continue;
            }
            let c: [_; 4] = std::array::from_fn(|b| {
                let at = b / 2 * 4 * wide + b % 2 * 4;
                t::forward_core(&rest(&from[at..], wide, &to[at..], wide))
            });
            out.dc[i] = t::forward_quant_chroma_dc(&c.map(|c| c[0]), q, new);
            let back = t::inverse_quant_chroma_dc(&out.dc[i], q);
            if out.dc[i] != [0; 4] {
                out.kind = out.kind.max(1);
            }
            for b in 0..4 {
                let mut levels = t::quantize(&c[b], q, if new { 3 } else { 6 });
                levels[0] = 0;
                if levels != [0; 16] {
                    out.kind = 2;
                }
                out.ac[i][b] = levels;
                let mut c = t::dequantize(&levels, q);
                c[0] = back[b];
                if c != [0; 16] {
                    add(
                        &mut to[b / 2 * 4 * wide + b % 2 * 4..],
                        wide,
                        &t::inverse_core(&c),
                    );
                }
            }
        }
        out
    }

    fn write_chroma(&mut self, x: usize, y: usize, c: &Chroma) -> [([u8; 2], [u8; 2]); 2] {
        let mut next = [([0; 2], [0; 2]); 2];
        if c.kind > 0 {
            for dc in &c.dc {
                encode_residual_block(&mut self.w, dc, 4, -1);
            }
        }
        if c.kind == 2 {
            for (i, ac) in c.ac.iter().enumerate() {
                let mut n = [0u8; 4];
                for b in 0..4 {
                    let left = if b % 2 == 1 {
                        Some(n[b - 1])
                    } else {
                        (x > 0).then_some(self.left.chroma[i].1[b / 2])
                    };
                    let above = if b > 1 {
                        Some(n[b - 2])
                    } else {
                        (y > 0).then(|| self.above[x].chroma[i].0[b])
                    };
                    n[b] = encode_residual_block(
                        &mut self.w,
                        &scan_4x4_ac(&ac[b]),
                        15,
                        nc_from_neighbors(left, above),
                    ) as u8;
                }
                next[i] = ([n[2], n[3]], [n[1], n[3]]);
            }
        }
        next
    }
}

#[derive(Default)]
struct Chroma {
    /// 0: nothing, 1: only the means, 2: all.
    kind: u32,
    dc: [[i32; 4]; 2],
    ac: [[[i32; 16]; 4]; 2],
}

fn first<const N: usize>(s: &[u8]) -> &[u8; N] {
    s.first_chunk().expect("a block inside the picture")
}

#[inline]
fn difference(a: &[u8; 16], b: &[u8; 16]) -> u32 {
    a.iter().zip(b).map(|(a, b)| a.abs_diff(*b) as u16).sum::<u16>() as u32
}

#[inline]
fn rest(a: &[u8], aw: usize, b: &[u8], bw: usize) -> [i32; 16] {
    let mut r = [0; 16];
    for (l, r) in r.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (a, b): (&[u8; 4], &[u8; 4]) = (first(&a[l * aw..]), first(&b[l * bw..]));
        for i in 0..4 {
            r[i] = a[i] as i32 - b[i] as i32;
        }
    }
    r
}

#[inline]
fn add(to: &mut [u8], wide: usize, r: &[i32; 16]) {
    for (l, r) in r.as_chunks::<4>().0.iter().enumerate() {
        for (to, r) in to[l * wide..][..4].iter_mut().zip(r) {
            *to = (*to as i32 + r).clamp(0, 255) as u8;
        }
    }
}

/// Whether all coefficients surely become 0, which saves the transform.
///
/// A coefficient becomes 1 from 5/6 of a step on. The one that needs the least for that is in the middle of the 4x4: it can be 0.4 times the sum
/// of the differences, so below 2.08 steps nothing is left. This uses 5/3 steps.
#[inline]
fn small(r: &[i32; 16], q: u8) -> bool {
    let sum: i32 = r.iter().map(|v| v.abs()).sum();
    // A coefficient becomes 1 from 5/6 of a step on. The coarsest scale is that of the mean: sum / 4 against the step 0.625 * 2^(q/6).
    const STEP: [i32; 6] = [160, 176, 208, 224, 256, 288]; // In 1/256.
    sum * 256 < (STEP[q as usize % 6] << (q / 6)) * 5 / 3
}

fn middle(a: i32, b: i32, c: i32) -> i32 {
    a.max(b).min(a.min(b).max(c))
}
