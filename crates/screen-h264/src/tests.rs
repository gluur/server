//! A decoder that shares no code with this encoder's decisions must show exactly the picture that the encoder believes it shows.
use super::*;
use rusty_h264_common::YuvFrame;
use rusty_h264_decoder::Decoder;

struct Dice(u32);
impl Dice {
    fn roll(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 as usize % n
    }
}

fn plain(w: usize, h: usize) -> YuvFrame {
    YuvFrame {
        width: w,
        height: h,
        y: vec![40; w * h],
        u: vec![120; w * h / 4],
        v: vec![130; w * h / 4],
    }
}

/// Encodes, decodes, and compares. Returns the bytes and the mean square error of the brightness.
fn step(e: &mut Encoder, d: &mut Decoder, p: &YuvFrame) -> (usize, f64) {
    let data = e.encode(&p.as_planes()).expect("a picture of the right size");
    let got = d
        .decode(&data)
        .expect("a correct stream")
        .expect("a picture at once");
    let (w, h) = (p.width, p.height);
    assert_eq!((got.width, got.height), (w, h));
    let wide = e.now.width;
    for l in 0..h {
        assert_eq!(got.y[l * w..][..w], e.now.y[l * wide..][..w], "line {l}");
    }
    for l in 0..h / 2 {
        assert_eq!(
            got.u[l * w / 2..][..w / 2],
            e.now.u[l * wide / 2..][..w / 2],
            "blue line {l}"
        );
        assert_eq!(
            got.v[l * w / 2..][..w / 2],
            e.now.v[l * wide / 2..][..w / 2],
            "red line {l}"
        );
    }
    let sum: f64 = got
        .y
        .iter()
        .zip(&p.y)
        .map(|(a, b)| (*a as f64 - *b as f64).powi(2))
        .sum();
    (data.len(), sum / (w * h) as f64)
}

fn encoder(w: usize, h: usize, kbps: u32, threads: usize) -> Encoder {
    Encoder::new(Config {
        width: w,
        height: h,
        kbps,
        fps: 30,
        threads,
    })
    .unwrap()
}

/// Boxes of noise, color and stripes appear, and parts of the screen move in all directions.
#[test]
fn decoder_and_encoder_agree() {
    for (w, h, kbps, threads) in [
        (16, 16, 500, 1),
        (18, 34, 50, 3),
        (322, 182, 100, 1),
        (322, 182, 100_000, 3),
        (640, 360, 2000, 4),
        (176, 144, 20, 2),
    ] {
        let mut dice = Dice(w as u32 * 7 + kbps);
        let (mut e, mut d, mut p) = (encoder(w, h, kbps, threads), Decoder::new(), plain(w, h));
        for n in 0..60 {
            if n % 23 == 22 {
                e.request_complete();
            }
            let (bw, bh) = (2 + dice.roll(w - 1) / 2 * 2, 2 + dice.roll(h - 1) / 2 * 2);
            let (x, y) = (dice.roll((w - bw) / 2 + 1) * 2, dice.roll((h - bh) / 2 + 1) * 2);
            match n % 5 {
                0 => {
                    let what = dice.roll(3);
                    for l in y..y + bh {
                        for c in x..x + bw {
                            p.y[l * w + c] = [
                                dice.roll(256),
                                c * 60 % 256,
                                if (l + c) % 5 == 0 { 255 } else { 0 },
                            ][what] as u8;
                            p.u[l / 2 * (w / 2) + c / 2] = [dice.roll(256), 240, 90][what] as u8;
                            p.v[l / 2 * (w / 2) + c / 2] = [dice.roll(256), 16, 90 + c % 50][what] as u8;
                        }
                    }
                }
                1 | 2 => {
                    // Everything moves, also by odd distances.
                    let old = p.clone();
                    let (dx, dy) = (dice.roll(9), dice.roll(9));
                    for l in 0..h {
                        for c in 0..w {
                            p.y[l * w + c] = old.y[(l + dy).min(h - 1) * w + (c + dx).min(w - 1)];
                        }
                    }
                    for l in 0..h / 2 {
                        for c in 0..w / 2 {
                            let at = (l + dy / 2).min(h / 2 - 1) * (w / 2) + (c + dx / 2).min(w / 2 - 1);
                            (p.u[l * w / 2 + c], p.v[l * w / 2 + c]) = (old.u[at], old.v[at]);
                        }
                    }
                }
                _ => {}
            }
            step(&mut e, &mut d, &p);
        }
    }
}

#[test]
fn still_screen_becomes_sharp_and_then_costs_nothing() {
    let (w, h) = (640, 360);
    let mut dice = Dice(5);
    let mut p = plain(w, h);
    for v in &mut p.y {
        *v = if dice.roll(4) == 0 { 200 } else { 30 };
    }
    let (mut e, mut d) = (encoder(w, h, 4000, 3), Decoder::new());
    let mut last = (0, 0.0);
    let mut n = 0;
    while !e.is_sharp() {
        last = step(&mut e, &mut d, &p);
        n += 1;
        assert!(n < 300, "it never becomes sharp");
    }
    assert!(last.1 < 6.5, "error {}", last.1); // 40 dB
    assert!(step(&mut e, &mut d, &p).0 < 60);
}

#[test]
fn scrolling_is_found() {
    let (w, h) = (640, 368);
    let mut dice = Dice(9);
    let tall: Vec<u8> = (0..w * h * 2)
        .map(|_| if dice.roll(3) == 0 { 220 } else { 20 })
        .collect();
    for down in [false, true] {
        let mut p = plain(w, h);
        let (mut e, mut d) = (encoder(w, h, 100_000, 2), Decoder::new());
        let mut sizes = Vec::new();
        for n in 0..8 {
            let from = if down { h - n * 32 } else { n * 32 };
            p.y.copy_from_slice(&tall[from * w..][..w * h]);
            sizes.push(step(&mut e, &mut d, &p).0);
        }
        assert!(sizes[1..].iter().all(|s| *s < sizes[0] / 4), "{sizes:?}");
    }
}

/// A busy screen may need more for a moment, but not for long.
#[test]
fn rate_is_kept() {
    let (w, h) = (640, 360);
    for kbps in [500, 3000] {
        let mut dice = Dice(3);
        let (mut e, mut d, mut p) = (encoder(w, h, kbps, 2), Decoder::new(), plain(w, h));
        let mut bytes = 0;
        for n in 0..150 {
            for (i, v) in p.y.iter_mut().enumerate() {
                let (x, y) = (i % w + n * 3, i / w + n);
                *v = (60 + (x / 3 % 60) + (y * 2 % 90) + dice.roll(6)) as u8;
            }
            let size = step(&mut e, &mut d, &p).0;
            bytes += if n >= 30 { size } else { 0 };
        }
        let rate = bytes as f64 * 8.0 * 30.0 / 120.0 / 1000.0;
        println!("wanted {kbps}, got {rate:.0} kbit/s");
        assert!(rate < 1.2 * kbps as f64, "{rate}");
    }
}

#[test]
fn wrong_sizes_are_refused() {
    for (width, height) in [(0, 0), (15, 16), (641, 360), (5000, 100)] {
        assert!(Encoder::new(Config {
            width,
            height,
            kbps: 1000,
            fps: 30,
            threads: 1
        })
        .is_none());
    }
    assert!(encoder(64, 64, 1000, 1)
        .encode(&plain(32, 64).as_planes())
        .is_none());
}

/// Small letters of strong contrast on a slow line. Also after a time in which little changed, and when everything changes.
#[test]
fn no_picture_blocks_a_slow_line() {
    let (w, h) = (1280, 720);
    for (kbps, fps) in [(500, 10), (1500, 30)] {
        let mut dice = Dice(11);
        let config = Config {
            width: w,
            height: h,
            kbps,
            fps,
            threads: 3,
        };
        let (mut e, mut d, mut p) = (Encoder::new(config).unwrap(), Decoder::new(), plain(w, h));
        let most = kbps as usize * 125; // One second.
        for n in 0..80 {
            if n % 25 == 0 {
                e.request_complete();
            }
            if n == 40 || n == 0 {
                for (i, v) in p.y.iter_mut().enumerate().skip(h / 2 * w) {
                    let (x, y) = (i % w, i / w);
                    let ink =
                        y % 20 < 14 && x % 10 < 8 && (x / 2 * 7 + y / 2 * 13 + x / 10 * (y / 20 + n)) % 5 < 2;
                    *v = if ink { 40 } else { 220 };
                }
            }
            let at = dice.roll(h / 2) * w;
            p.y[at..at + 100].fill(dice.roll(256) as u8);
            let size = step(&mut e, &mut d, &p).0;
            assert!(
                size <= most,
                "picture {n} at {kbps} kbit/s: {size} bytes, not {most}"
            );
        }
    }
}

/// With few pictures per second, one picture may take so many bits that bits times blocks need more than 32 bits.
#[test]
fn few_large_pictures() {
    let config = Config {
        width: 1280,
        height: 720,
        kbps: 3000,
        fps: 2,
        threads: 1,
    };
    let (mut e, mut d, mut p) = (Encoder::new(config).unwrap(), Decoder::new(), plain(1280, 720));
    // Something to sharpen in every block.
    let mut dice = Dice(13);
    for v in &mut p.y {
        *v = if dice.roll(4) == 0 { 200 } else { 30 };
    }
    for _ in 0..12 {
        step(&mut e, &mut d, &p);
    }
}
