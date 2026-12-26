//! An H.264 encoder for computer screens (Constrained Baseline), without unsafe code.
//!
//! - A block that did not change since the last picture is not looked at again, except to make it sharper.
//! - Scrolling is found by comparing narrow strips of the screen with the last picture.
//! - Each thread encodes one slice, which is a group of whole rows of blocks.
//!
//! It has no deblocking filter, moves blocks by whole pixels only, and predicts new blocks from their edges as 16x16.
#![forbid(unsafe_code)]

mod picture;
mod slice;
#[cfg(test)]
mod tests;

use picture::{Picture, Strips};
use rusty_h264_common::{BitWriter, NalUnit, NalUnitType, YuvPlanes};
use slice::{Slice, SliceResult};

/// What the encoder should do.
#[derive(Clone, Copy, Debug)]
pub struct Config {
    pub width: usize,
    pub height: usize,
    pub kbps: u32,
    pub fps: u32,
    pub threads: usize,
}

/// The finest quantizer, for a screen that stands still.
const SHARP: u8 = 16;
/// The steps on the way there.
const HALF_SHARP: u8 = 26;
const READABLE: u8 = 36;
const FINEST: f32 = 16.0;
const COARSEST: f32 = 42.0;
/// A complete picture may take this many seconds of the line, and so may a screen that changes completely.
const LARGE: f32 = 0.35;
/// How often a picture is encoded at most, to make it small enough.
const TRIES: u32 = 4;

/// The size of a quantizer's steps, up to a factor.
fn step(quantizer: u8) -> f32 {
    2f32.powf(quantizer as f32 / 6.0)
}

/// The quantizer that brings a picture to a number of bytes.
fn quantizer_for(weight: f32, bytes: f32) -> f32 {
    6.0 * (weight / 8.0 / bytes).log2()
}

pub struct Encoder {
    config: Config,
    /// Size in blocks of 16x16.
    size: (usize, usize),
    source: Picture,
    now: Picture,
    before: Picture,
    changed: Vec<bool>,
    /// The quantizer with which each block was last encoded.
    quality: Vec<u8>,
    strips: Strips,
    complete: bool,
    frame_num: u32,
    idr: u32,
    /// Bits of one changed block, multiplied by the step size of its quantizer.
    weight: f32,
    /// The same for the blocks of a complete picture.
    complete_weight: f32,
    last_quantizer: f32,
    /// Bytes above the wanted rate that were already sent.
    debt: f32,
}

impl Encoder {
    pub fn new(config: Config) -> Option<Self> {
        let Config { width, height, .. } = config;
        let even = width % 2 == 0 && height % 2 == 0;
        if !even || !(16..=4096).contains(&width) || !(16..=4096).contains(&height) || config.fps == 0 {
            return None;
        }
        let size = (width.div_ceil(16), height.div_ceil(16));
        Some(Encoder {
            config: Config {
                threads: config.threads.clamp(1, size.1.min(8)),
                ..config
            },
            size,
            source: Picture::new(size),
            now: Picture::new(size),
            before: Picture::new(size),
            changed: vec![true; size.0 * size.1],
            quality: vec![51; size.0 * size.1],
            strips: Strips::default(),
            complete: true,
            frame_num: 0,
            idr: 0,
            weight: 2000.0,
            complete_weight: 2000.0,
            last_quantizer: HALF_SHARP.into(),
            debt: 0.0,
        })
    }

    /// The next picture can be decoded without earlier ones.
    pub fn request_complete(&mut self) {
        self.complete = true;
    }

    /// Whether another picture with the same contents would bring anything. If not, it need not be encoded.
    pub fn is_sharp(&self) -> bool {
        !self.complete && self.quality.iter().all(|&q| q <= SHARP)
    }

    /// Encodes one picture as a stream with start codes. `None` if the planes have the wrong size.
    pub fn encode(&mut self, from: &YuvPlanes) -> Option<Vec<u8>> {
        if from.width != self.config.width || from.height != self.config.height || !from.is_valid() {
            return None;
        }
        let rows = self.size.1.div_ceil(self.config.threads);
        picture::update(from, &mut self.source, &mut self.changed, self.size, rows);
        let changed = self.changed.iter().filter(|c| **c).count();
        let moves = if changed > 0 {
            self.strips.moves(&self.source)
        } else {
            [0; picture::STRIPS]
        };
        let complete = std::mem::take(&mut self.complete);

        let each = self.config.kbps as f32 * 125.0 / self.config.fps as f32;
        let large = (self.config.kbps as f32 * 125.0 * LARGE).max(each * 2.0);
        let todo = if complete { self.changed.len() } else { changed };
        let blocks = todo.max(1) as f32;
        let room = if complete {
            large
        } else {
            (each * 1.5 - self.debt * 0.25).max(each * 0.3)
        };
        let weight = if complete {
            self.complete_weight
        } else {
            self.weight
        };
        let wanted = quantizer_for(weight * blocks, room);
        let mut quantizer = if complete {
            wanted.clamp(FINEST, 51.0) as u8
        } else {
            // Finer only in small steps: how much that costs is a guess until it was tried.
            wanted.max(self.last_quantizer - 2.0).clamp(FINEST, COARSEST) as u8
        };
        // Sharpening uses only what is left.
        let expected = self.weight * changed as f32 / 8.0 / step(quantizer);
        let spare = if complete || self.debt > each {
            0.0
        } else {
            (each - expected).max(0.0)
        };
        let spare_bits = (spare * 8.0) as usize;

        if complete {
            self.frame_num = 0;
            self.idr = (self.idr + 1) % 16;
        }
        std::mem::swap(&mut self.now, &mut self.before);
        let quality = self.quality.clone();
        let mut tries = 1;
        let (results, seen) = loop {
            let results = self.slices(rows, complete, quantizer, moves, spare_bits);
            let bits = results.iter().map(|r| r.changed_bits).sum::<usize>() as f32;
            let seen = bits * step(quantizer);
            // Much too large for a slow line: once more and coarser, before anyone sees it.
            if bits / 8.0 <= large * 1.3 || quantizer >= 51 || tries == TRIES {
                break (results, seen / blocks);
            }
            quantizer = quantizer_for(seen, large).max(quantizer as f32 + 2.0).min(51.0) as u8;
            self.quality.copy_from_slice(&quality);
            tries += 1;
        };
        let mut out = Vec::new();
        if complete {
            self.headers(&mut out);
            self.complete_weight = seen.max(50.0);
        } else if todo > 0 {
            self.last_quantizer = quantizer.into();
            let trust = if tries > 1 {
                1.0
            } else {
                0.5 * (blocks / 200.0).min(1.0)
            };
            self.weight = (self.weight + (seen - self.weight) * trust).max(50.0);
        }
        let kind = if complete {
            NalUnitType::IdrSlice
        } else {
            NalUnitType::NonIdrSlice
        };
        for r in results {
            NalUnit::new(3, kind, r.data).write_annex_b(&mut out);
        }
        self.frame_num = (self.frame_num + 1) % 16;
        self.debt = (self.debt + out.len() as f32 - each).clamp(0.0, each * 15.0);
        Some(out)
    }

    fn slices(
        &mut self,
        rows: usize,
        complete: bool,
        quantizer: u8,
        moves: [i32; picture::STRIPS],
        spare: usize,
    ) -> Vec<SliceResult> {
        let (wide, _) = self.size;
        let (source, before, changed) = (&self.source, &self.before, &self.changed);
        let (frame_num, idr) = (self.frame_num, self.idr);
        // What is left goes to the slices with blocks that are not sharp yet.
        let dull: Vec<usize> = (self.quality.chunks(wide * rows))
            .map(|q| q.iter().filter(|q| **q > SHARP).count())
            .collect();
        let all_dull = dull.iter().sum::<usize>().max(1);
        let luma = self.now.y.chunks_mut(wide * 256 * rows);
        let blue = self.now.u.chunks_mut(wide * 64 * rows);
        let red = self.now.v.chunks_mut(wide * 64 * rows);
        let quality = self.quality.chunks_mut(wide * rows);
        let mut work: Vec<_> = luma
            .zip(blue)
            .zip(red)
            .zip(quality)
            .enumerate()
            .map(|(i, (((y, u), v), quality))| {
                let mut w = BitWriter::with_capacity(y.len() / 16);
                w.write_ue((i * rows * wide) as u32);
                w.write_ue(if complete { 7 } else { 5 });
                w.write_ue(0);
                w.write_bits(frame_num, 4);
                if complete {
                    w.write_ue(idr);
                    w.write_bits(0, 2);
                } else {
                    w.write_bits(0, 3);
                }
                w.write_se(quantizer as i32 - 26);
                w.write_ue(1); // No deblocking filter.
                Slice::new(
                    source,
                    before,
                    changed,
                    [y, u, v],
                    quality,
                    wide,
                    i * rows,
                    complete,
                    quantizer,
                    moves,
                    // With 32 bits the product may not fit in `usize`; the result always does.
                    (spare as u64 * dull[i] as u64 / all_dull as u64) as usize,
                    w,
                )
            })
            .collect();
        let last = work.pop();
        std::thread::scope(|s| {
            let others: Vec<_> = work.into_iter().map(|w| s.spawn(move || w.run())).collect();
            let last = last.map(Slice::run);
            others
                .into_iter()
                .filter_map(|t| t.join().ok())
                .chain(last)
                .collect()
        })
    }

    fn headers(&self, out: &mut Vec<u8>) {
        let (wide, high) = self.size;
        let mut w = BitWriter::new();
        w.write_bits(66, 8);
        w.write_bits(0xc0, 8);
        w.write_bits(42, 8);
        w.write_ue(0);
        w.write_ue(0); // frame_num has 4 bits.
        w.write_ue(2); // Pictures are shown in the order of the stream.
        w.write_ue(1);
        w.write_bit(false);
        w.write_ue(wide as u32 - 1);
        w.write_ue(high as u32 - 1);
        w.write_bits(0b11, 2);
        let cut = (wide * 16 - self.config.width, high * 16 - self.config.height);
        w.write_bit(cut != (0, 0));
        if cut != (0, 0) {
            for v in [0, cut.0 / 2, 0, cut.1 / 2] {
                w.write_ue(v as u32);
            }
        }
        // Only the promise that nothing is reordered, so that a decoder shows each picture at once.
        w.write_bit(true);
        w.write_bits(0, 8);
        w.write_bit(true);
        w.write_bit(true);
        for v in [0, 0, 15, 15, 0, 1] {
            w.write_ue(v);
        }
        w.rbsp_trailing_bits();
        NalUnit::new(3, NalUnitType::Sps, w.into_bytes()).write_annex_b(out);
        let mut w = BitWriter::new();
        w.write_ue(0);
        w.write_ue(0);
        w.write_bits(0, 2);
        w.write_ue(0);
        w.write_ue(0);
        w.write_ue(0);
        w.write_bits(0, 3);
        for _ in 0..3 {
            w.write_se(0);
        }
        w.write_bits(0b100, 3); // Slices say themselves whether they use the deblocking filter.
        w.rbsp_trailing_bits();
        NalUnit::new(3, NalUnitType::Pps, w.into_bytes()).write_annex_b(out);
    }
}
