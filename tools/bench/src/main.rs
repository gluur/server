//! Measures the parts that decide whether the design of the server holds on a small board.
//!
//! Prints plain lines, writes no files and needs no root. One run takes about a minute.
//! `gluur-bench tls ipc` runs only those parts.

mod idle;
mod ipc;
mod password;
mod rtc;
mod srtp;
mod tls;

use std::time::{Duration, Instant};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Repeats `f` for at least `min` and returns the number of rounds and the time taken.
pub fn repeat(min: Duration, mut f: impl FnMut() -> Result<()>) -> Result<(u32, Duration)> {
    let start = Instant::now();
    let mut n = 0;
    loop {
        f()?;
        n += 1;
        let t = start.elapsed();
        if t >= min {
            return Ok((n, t));
        }
    }
}

pub fn mb_per_s(bytes: usize, t: Duration) -> f64 {
    bytes as f64 / 1e6 / t.as_secs_f64()
}

type Part = (&'static str, fn() -> Result<()>);

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--ipc-child") => return ipc::child(args.get(1).map_or("", String::as_str)),
        Some("--idle-child") => return idle::child(),
        _ => {}
    }
    let parts: [Part; 6] = [
        ("tls", tls::run),
        ("srtp", srtp::run),
        ("rtc", rtc::run),
        ("ipc", ipc::run),
        ("idle", idle::run),
        ("password", password::run),
    ];
    if let Some(a) = args.iter().find(|a| !parts.iter().any(|p| p.0 == *a)) {
        return Err(format!("unknown part {a}; known: tls srtp rtc ipc idle password").into());
    }
    let start = Instant::now();
    println!(
        "gluur-bench {} for {}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::ARCH
    );
    let mut failed = false;
    for (name, run) in parts {
        if args.is_empty() || args.iter().any(|a| a == name) {
            println!("== {name}");
            if let Err(e) = run() {
                println!("{name}: FAILED: {e}");
                failed = true;
            }
        }
    }
    println!("== done in {:.0} s", start.elapsed().as_secs_f64());
    if failed {
        std::process::exit(1);
    }
    Ok(())
}
