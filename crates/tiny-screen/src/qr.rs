//! QR codes for a web address, of the two smallest sizes; ISO/IEC 18004.

/// The letters that a small code can have. An address of a web page may be in capitals, up to its path.
const LETTERS: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ $%*+-./:";

/// How many letters fit, the bytes for data and for corrections, and the number for the level of corrections.
struct Kind {
    side: usize,
    most: usize,
    data: usize,
    more: usize,
    level: u32,
}

/// Version 1 with level L, and version 2 with level M. On a lit display nothing covers a part of the code.
const KINDS: [Kind; 2] = [
    Kind {
        side: 21,
        most: 25,
        data: 19,
        more: 7,
        level: 1,
    },
    Kind {
        side: 25,
        most: 38,
        data: 28,
        more: 16,
        level: 0,
    },
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Qr {
    side: usize,
    dark: Vec<bool>,
}

impl Qr {
    /// `None`: it is too long, or has other letters than capitals, digits and those of an address.
    pub fn new(text: &str) -> Option<Self> {
        let kind = KINDS.iter().find(|k| text.len() <= k.most)?;
        let numbers: Option<Vec<u32>> = text
            .bytes()
            .map(|b| LETTERS.iter().position(|l| *l == b).map(|n| n as u32))
            .collect();
        let bytes = code(&numbers?, kind);
        let all = (0..8).map(|mask| Qr::with(kind, &bytes, mask));
        all.min_by_key(Qr::badness)
    }

    /// The number of dark and light squares in one direction, without the light border.
    pub fn side(&self) -> i32 {
        self.side as i32
    }

    /// Light outside.
    pub fn is_dark(&self, x: i32, y: i32) -> bool {
        let inside = 0..self.side();
        inside.contains(&x) && inside.contains(&y) && self.dark[y as usize * self.side + x as usize]
    }

    fn with(kind: &Kind, bytes: &[u8], mask: u32) -> Self {
        let n = kind.side;
        let mut q = Qr {
            side: n,
            dark: vec![false; n * n],
        };
        let mut fixed = q.clone();
        let mut put = |x: usize, y: usize, dark: bool| {
            q.dark[y * n + x] = dark;
            fixed.dark[y * n + x] = true;
        };
        for i in 0..n {
            put(i, 6, i % 2 == 0);
            put(6, i, i % 2 == 0);
        }
        for (cx, cy) in [(3, 3), (n - 4, 3), (3, n - 4)] {
            for y in (cy.max(4) - 4)..(cy + 5).min(n) {
                for x in (cx.max(4) - 4)..(cx + 5).min(n) {
                    let ring = x.abs_diff(cx).max(y.abs_diff(cy));
                    put(x, y, ring != 2 && ring != 4);
                }
            }
        }
        if n == 25 {
            for y in 16..21 {
                for x in 16..21 {
                    put(x, y, x.abs_diff(18).max(y.abs_diff(18)) != 1);
                }
            }
        }
        // The level and the mask, twice, with their own corrections.
        let what = kind.level << 3 | mask;
        let mut rest = what << 10;
        for i in (10..15).rev() {
            if rest >> i & 1 == 1 {
                rest ^= 0x537 << (i - 10);
            }
        }
        let what = (what << 10 | rest) ^ 0x5412;
        for i in 0..15 {
            let bit = what >> i & 1 == 1;
            match i {
                0..6 => put(8, i, bit),
                6 | 7 => put(8, i + 1, bit),
                8 => put(7, 8, bit),
                _ => put(14 - i, 8, bit),
            }
            if i < 8 {
                put(n - 1 - i, 8, bit);
            } else {
                put(8, n - 15 + i, bit);
            }
        }
        put(8, n - 8, true);

        // The data: up and down in pairs of columns, from the right.
        let mut bits = bytes
            .iter()
            .flat_map(|b| (0..8).rev().map(move |i| b >> i & 1 == 1));
        let columns = (0..n).rev().filter(|x| *x != 6).step_by(2);
        for (pair, right) in columns.enumerate() {
            // The line at column 6 is left out.
            let left = right - 1;
            for step in 0..n {
                let y = if pair % 2 == 0 { n - 1 - step } else { step };
                for x in [right, left] {
                    if !fixed.dark[y * n + x] {
                        let bit = bits.next().unwrap_or(false);
                        q.dark[y * n + x] = bit != masked(mask, x, y);
                    }
                }
            }
        }
        q
    }

    /// How hard it is to read, by the four rules of the standard.
    fn badness(&self) -> usize {
        let n = self.side;
        let mut bad = 0;
        for across in [true, false] {
            for a in 0..n {
                let line: Vec<bool> = (0..n)
                    .map(|b| self.dark[if across { a * n + b } else { b * n + a }])
                    .collect();
                for run in line.chunk_by(|a, b| a == b) {
                    bad += if run.len() >= 5 { run.len() - 2 } else { 0 };
                }
                // Looks like a corner.
                let corner = [true, false, true, true, true, false, true];
                for i in 0..=n - 7 {
                    let light = |mut r: std::ops::Range<usize>| r.all(|i| i >= n || !line[i]);
                    if line[i..i + 7] == corner && (light(i.max(4) - 4..i) || light(i + 7..i + 11))
                    {
                        bad += 40;
                    }
                }
            }
        }
        for y in 1..n {
            for x in 1..n {
                let at = |x: usize, y: usize| self.dark[y * n + x];
                let is = at(x, y);
                if at(x - 1, y) == is && at(x, y - 1) == is && at(x - 1, y - 1) == is {
                    bad += 3;
                }
            }
        }
        let percent = self.dark.iter().filter(|d| **d).count() * 100 / (n * n);
        bad + percent.abs_diff(50) / 5 * 10
    }
}

fn masked(mask: u32, x: usize, y: usize) -> bool {
    0 == match mask {
        0 => (x + y) % 2,
        1 => y % 2,
        2 => x % 3,
        3 => (x + y) % 3,
        4 => (y / 2 + x / 3) % 2,
        5 => x * y % 2 + x * y % 3,
        6 => (x * y % 2 + x * y % 3) % 2,
        _ => ((x + y) % 2 + x * y % 3) % 2,
    }
}

/// The data and the corrections.
fn code(letters: &[u32], kind: &Kind) -> Vec<u8> {
    let mut bits = Vec::new();
    let mut add = |n: u32, count: u32| bits.extend((0..count).rev().map(|i| n >> i & 1));
    // Letters and digits in pairs, and how many.
    add(2, 4);
    add(letters.len() as u32, 9);
    for pair in letters.chunks(2) {
        match *pair {
            [a, b] => add(a * 45 + b, 11),
            [a] => add(a, 6),
            _ => {}
        }
    }
    add(0, 4);
    let mut bytes: Vec<u8> = bits
        .chunks(8)
        .map(|c| {
            c.iter()
                .enumerate()
                .fold(0, |b, (i, n)| b | (*n as u8) << (7 - i))
        })
        .collect();
    // There is always room for all of it, but maybe not for the whole end.
    bytes.truncate(kind.data);
    let fill = [0xec, 0x11].into_iter().cycle();
    bytes.extend(fill.take(kind.data - bytes.len()));

    // Reed-Solomon: the product of all (x - 2^i).
    let mut by = vec![1u8];
    let mut root = 1;
    for _ in 0..kind.more {
        let mut next = by.clone();
        next.push(0);
        for (i, b) in by.iter().enumerate() {
            next[i + 1] ^= times(*b, root);
        }
        by = next;
        root = times(root, 2);
    }
    let mut rest = bytes.clone();
    rest.resize(kind.data + kind.more, 0);
    for i in 0..kind.data {
        let first = rest[i];
        for (j, b) in by.iter().enumerate() {
            rest[i + j] ^= times(*b, first);
        }
    }
    bytes.extend(&rest[kind.data..]);
    bytes
}

/// In the field of the standard, with the polynomial 0x11d.
fn times(mut a: u8, mut b: u8) -> u8 {
    let mut n = 0;
    while b > 0 {
        if b & 1 == 1 {
            n ^= a;
        }
        a = a << 1 ^ if a & 0x80 > 0 { 0x1d } else { 0 };
        b >>= 1;
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The example in the standard is with digits; this one is well known from other descriptions: "HELLO WORLD" in version 1 with level M.
    #[test]
    fn the_corrections_are_those_of_a_known_code() {
        let kind = Kind {
            side: 21,
            most: 20,
            data: 16,
            more: 10,
            level: 0,
        };
        let letters: Vec<u32> = b"HELLO WORLD"
            .iter()
            .map(|b| LETTERS.iter().position(|l| l == b).unwrap() as u32)
            .collect();
        let all = code(&letters, &kind);
        assert_eq!(
            all[..16],
            [
                32, 91, 11, 120, 209, 114, 220, 77, 67, 64, 236, 17, 236, 17, 236, 17
            ]
        );
        assert_eq!(all[16..], [196, 35, 39, 119, 235, 215, 231, 226, 93, 23]);
    }

    #[test]
    fn each_address_fits() {
        let side = |t: &str| Qr::new(t).map(|q| q.side());
        assert_eq!(side("HTTPS://192.0.2.34"), Some(21));
        assert_eq!(side("HTTPS://255.255.255.255"), Some(21));
        assert_eq!(side("HTTPS://255.255.255.255:65535"), Some(25));
        assert_eq!(side("https://192.0.2.34"), None);
        assert_eq!(side(&"A".repeat(38)), Some(25));
        assert_eq!(side(&"A".repeat(39)), None);
        let q = Qr::new("HTTPS://192.0.2.34").unwrap();
        // A corner, and nothing outside.
        assert!(q.is_dark(0, 0) && !q.is_dark(1, 1) && q.is_dark(2, 2));
        assert!(!q.is_dark(-1, 0) && !q.is_dark(0, 21));
    }
}
