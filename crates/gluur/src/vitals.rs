//! Temperature, processor, memory and network of the device, for the screen. Everything is opened before the role gives up its rights,
//! and then only read again.

use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::time::Instant;

use gluur_screen::{Traffic, Vitals};

pub struct Meter {
    temperature: Option<File>,
    stat: Option<File>,
    memory: Option<File>,
    up: Option<File>,
    network: Option<File>,
    link: Option<File>,
    /// The processor's time, all of it and what it did nothing in.
    time: Option<(u64, u64)>,
    /// Bytes out and in, and when.
    bytes: Option<(u64, u64, Instant)>,
}

/// Of Ethernet. The other ways into the device are slow or rare.
const NETWORK: &str = "eth0";

impl Meter {
    pub fn open() -> Self {
        let open = |p: &str| File::open(Path::new(p)).ok();
        Meter {
            temperature: open("/sys/class/thermal/thermal_zone0/temp"),
            stat: open("/proc/stat"),
            memory: open("/proc/meminfo"),
            up: open("/proc/uptime"),
            network: open("/proc/self/net/dev"),
            link: open(&format!("/sys/class/net/{NETWORK}/speed")),
            time: None,
            bytes: None,
        }
    }

    pub fn read(&mut self, now: Instant) -> Vitals {
        let time = text(&self.stat).and_then(|t| times(&t));
        let before = std::mem::replace(&mut self.time, time);
        let busy = before.zip(time).and_then(|(b, n)| {
            let (all, idle) = (n.0.checked_sub(b.0)?, n.1.saturating_sub(b.1));
            (all > 0).then(|| (100 * all.saturating_sub(idle) / all) as u8)
        });
        let bytes = text(&self.network)
            .and_then(|t| counters(&t, NETWORK))
            .map(|(out, into)| (out, into, now));
        let before = std::mem::replace(&mut self.bytes, bytes);
        let traffic = before.zip(bytes).map(|(b, n)| {
            let time = n.2.saturating_duration_since(b.2).as_millis().max(1);
            // Bits in a millisecond are kilobits in a second.
            let rate = |new: u64, old: u64| {
                let bits = 8 * u128::from(new.saturating_sub(old));
                u32::try_from(bits / time).unwrap_or(u32::MAX)
            };
            Traffic {
                out: rate(n.0, b.0),
                into: rate(n.1, b.1),
                sent: n.0 / 1_000_000,
            }
        });
        let number = |f: &Option<File>| text(f)?.trim().parse::<i64>().ok();
        let up = text(&self.up).and_then(|t| t.split('.').next()?.parse().ok());
        Vitals {
            temperature: number(&self.temperature).map(|t| (t / 1000) as i32),
            busy,
            memory: text(&self.memory).and_then(|t| memory(&t)),
            up: up.unwrap_or(0),
            traffic,
            link: number(&self.link).and_then(|n| u32::try_from(n).ok()),
        }
    }
}

/// The kernel writes these files anew each time that somebody reads them from the start.
fn text(file: &Option<File>) -> Option<String> {
    let mut data = vec![0; 4096];
    let n = whole(file.as_ref()?, &mut data).ok()?;
    data.truncate(n);
    Some(String::from_utf8_lossy(&data).into_owned())
}

fn whole(file: &File, data: &mut [u8]) -> io::Result<usize> {
    let mut n = 0;
    while n < data.len() {
        match file.read_at(&mut data[n..], n as u64)? {
            0 => break,
            more => n += more,
        }
    }
    Ok(n)
}

/// All the time, and the time without work.
fn times(stat: &str) -> Option<(u64, u64)> {
    let line = stat.lines().next()?.strip_prefix("cpu ")?;
    let all: Vec<u64> = line
        .split_ascii_whitespace()
        .map_while(|w| w.parse().ok())
        .take(8)
        .collect();
    // It also does nothing while it waits for the card.
    (all.len() > 4).then(|| (all.iter().sum(), all[3] + all[4]))
}

/// Megabytes in use, and all.
fn memory(text: &str) -> Option<(u32, u32)> {
    let get = |name: &str| {
        let line = text.lines().find_map(|l| l.strip_prefix(name))?;
        line.split_ascii_whitespace().next()?.parse::<u32>().ok()
    };
    let (all, free) = (get("MemTotal:")?, get("MemAvailable:")?);
    Some((all.saturating_sub(free) / 1024, all / 1024))
}

/// Bytes that went out and came in.
fn counters(text: &str, name: &str) -> Option<(u64, u64)> {
    let line = text
        .lines()
        .find_map(|l| l.trim_start().strip_prefix(name)?.strip_prefix(':'))?;
    let mut all = line.split_ascii_whitespace().map(|w| w.parse().ok());
    let into = all.next()??;
    let out = all.nth(7)??;
    Some((out, into))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_files_of_the_kernel_are_read() {
        let stat = "cpu  10 0 20 60 5 0 5 0 0 0\ncpu0 10 0 20 60 5 0 5 0 0 0\n";
        assert_eq!(times(stat), Some((100, 65)));
        assert_eq!(times("intr 1"), None);
        let text = "MemTotal:         249856 kB\nMemFree: 9 kB\nMemAvailable:     187392 kB\n";
        assert_eq!(memory(text), Some((61, 244)));
        let net = "Inter-|   Receive\n face |bytes\n    lo:  1 0 0 0 0 0 0 0 2 0\n  eth0: 340 3 0 0 0 0 0 0 5600 7 0 0 0 0 0 0\n";
        assert_eq!(counters(net, "eth0"), Some((5600, 340)));
        assert_eq!(counters(net, "eth1"), None);
        let mut m = Meter::open();
        m.read(Instant::now());
        // This runs on Linux only, and there these exist.
        assert!(m.read(Instant::now()).memory.is_some());
    }
}
