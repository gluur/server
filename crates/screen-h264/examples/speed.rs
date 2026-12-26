//! Encodes raw I420 from standard input and prints the time for each picture.
//! Usage: speed WIDTH HEIGHT KBPS THREADS    Environment: OUT, a file for the stream
use rusty_h264_common::YuvPlanes;
use screen_h264::{Config, Encoder};
use std::io::{Read, Write};
use std::time::Instant;
fn main() {
    let a: Vec<usize> = std::env::args().skip(1).map(|a| a.parse().unwrap()).collect();
    let (w, h) = (a[0], a[1]);
    let mut e = Encoder::new(Config {
        width: w,
        height: h,
        kbps: a[2] as u32,
        fps: 30,
        threads: a[3],
    })
    .unwrap();
    let mut out = std::env::var("OUT")
        .ok()
        .map(|p| std::fs::File::create(p).unwrap());
    let mut all = Vec::new();
    std::io::stdin().read_to_end(&mut all).unwrap();
    let (mut first, mut rest, mut worst, mut bytes, mut big, mut n) = (0.0, 0.0, 0f64, 0, 0, 0);
    let mut sharp = None;
    for p in all.chunks_exact(w * h * 3 / 2) {
        let (y, c) = p.split_at(w * h);
        let (u, v) = c.split_at(w * h / 4);
        let p = YuvPlanes::new(w, h, y, u, v, w, w / 2).unwrap();
        let t = Instant::now();
        let d = e.encode(&p).unwrap();
        let t = t.elapsed().as_secs_f64() * 1e3;
        if n == 0 {
            first = t
        } else {
            rest += t;
            worst = worst.max(t);
            bytes += d.len();
            big = big.max(d.len())
        }
        if sharp.is_none() && e.is_sharp() {
            sharp = Some(n)
        }
        if let Some(o) = &mut out {
            o.write_all(&d).unwrap()
        }
        n += 1;
    }
    let m = (n - 1) as f64;
    println!("first {first:.1} ms, others {:.2} ms (worst {worst:.1}), {:.0} bytes each (most {big}), sharp at {sharp:?}", rest / m, bytes as f64 / m);
}
