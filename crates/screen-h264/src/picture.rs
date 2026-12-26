//! Pictures in whole blocks, and what changed between them.
use rusty_h264_common::YuvPlanes;
use std::collections::HashMap;

pub struct Picture {
    pub y: Vec<u8>,
    pub u: Vec<u8>,
    pub v: Vec<u8>,
    /// Pixels in a line of `y`.
    pub width: usize,
    pub height: usize,
}

impl Picture {
    pub fn new((wide, high): (usize, usize)) -> Self {
        let blocks = wide * high;
        Picture {
            y: vec![0; blocks * 256],
            u: vec![128; blocks * 64],
            v: vec![128; blocks * 64],
            width: wide * 16,
            height: high * 16,
        }
    }
}

/// Copies the changed blocks of a new picture and notes which they are. Pixels outside repeat the edge.
pub fn update(
    from: &YuvPlanes,
    to: &mut Picture,
    changed: &mut [bool],
    (wide, _): (usize, usize),
    rows: usize,
) {
    let (y, u, v) = (
        to.y.chunks_mut(wide * 256 * rows),
        to.u.chunks_mut(wide * 64 * rows),
        to.v.chunks_mut(wide * 64 * rows),
    );
    std::thread::scope(|s| {
        for (i, (((y, u), v), changed)) in y.zip(u).zip(v).zip(changed.chunks_mut(wide * rows)).enumerate() {
            let mut work = move || {
                let row = i * rows;
                changed.fill(false);
                plane::<16>(
                    from.y,
                    from.stride_y,
                    (from.width, from.height),
                    y,
                    wide,
                    row,
                    changed,
                );
                let half = (from.width / 2, from.height / 2);
                plane::<8>(from.u, from.stride_c, half, u, wide, row, changed);
                plane::<8>(from.v, from.stride_c, half, v, wide, row, changed);
            };
            if (i + 1) * rows * 16 >= from.height {
                work()
            } else {
                s.spawn(work);
            }
        }
    });
}

fn plane<const N: usize>(
    from: &[u8],
    stride: usize,
    (w, h): (usize, usize),
    to: &mut [u8],
    wide: usize,
    row: usize,
    changed: &mut [bool],
) {
    for (line, to) in to.chunks_exact_mut(wide * N).enumerate() {
        let from = &from[(row * N + line).min(h - 1) * stride..][..w];
        let changed = &mut changed[line / N * wide..][..wide];
        let whole = w / N;
        for ((a, b), c) in from
            .as_chunks::<N>()
            .0
            .iter()
            .zip(to.as_chunks_mut::<N>().0)
            .zip(changed.iter_mut())
        {
            if a != b {
                b.copy_from_slice(a);
                *c = true;
            }
        }
        if whole < wide {
            let mut a = [from[w - 1]; N];
            a[..w - whole * N].copy_from_slice(&from[whole * N..]);
            let b = &mut to[whole * N..];
            if a != *b {
                b.copy_from_slice(&a);
                changed[whole] = true;
            }
        }
    }
}

pub const STRIPS: usize = 8;
const STRIP: usize = 32;

/// A number for each line of each strip, to find parts of the screen that moved up or down.
#[derive(Default)]
pub struct Strips {
    lines: [Vec<u64>; STRIPS],
}

impl Strips {
    /// How far each strip moved, as the distance to its old place. 0 if nothing was found.
    pub fn moves(&mut self, p: &Picture) -> [i32; STRIPS] {
        let mut moves = [0; STRIPS];
        for (i, (old, best)) in self.lines.iter_mut().zip(&mut moves).enumerate() {
            let x = (p.width * (2 * i + 1) / (2 * STRIPS))
                .saturating_sub(STRIP / 2)
                .min(p.width.saturating_sub(STRIP));
            let new: Vec<u64> =
                p.y.chunks_exact(p.width)
                    .map(|l| line(&l[x..(x + STRIP).min(p.width)]))
                    .collect();
            if old.len() == new.len() {
                let places: HashMap<u64, usize> = old
                    .iter()
                    .enumerate()
                    .filter(|(_, v)| **v != 0)
                    .map(|(y, v)| (*v, y))
                    .collect();
                let mut votes: HashMap<i32, u32> = HashMap::new();
                for (y, v) in new.iter().enumerate().filter(|(y, v)| **v != 0 && **v != old[*y]) {
                    if let Some(&at) = places.get(v) {
                        *votes.entry(at as i32 - y as i32).or_default() += 1;
                    }
                }
                *best = votes
                    .into_iter()
                    .filter(|v| v.1 >= 8)
                    .max_by_key(|v| (v.1, v.0))
                    .map_or(0, |v| v.0);
            }
            *old = new;
        }
        moves
    }
}

/// 0 for a line of one color, which looks the same everywhere.
fn line(l: &[u8]) -> u64 {
    if l.iter().all(|&v| v == l[0]) {
        return 0;
    }
    l.chunks(8).fold(1, |h: u64, c| {
        let mut b = [0; 8];
        b[..c.len()].copy_from_slice(c);
        (h ^ u64::from_le_bytes(b))
            .wrapping_mul(0x9e37_79b9_7f4a_7c15)
            .rotate_left(29)
    }) | 1
}
