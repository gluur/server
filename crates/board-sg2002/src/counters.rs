//! What the kernel tells about the video input and its users.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

const FILE: &str = "/proc/cvitek/vi_dbg";

/// Pictures per second that arrive, measured by the kernel. Reading that takes about a second, so a thread does it.
#[derive(Clone, Default)]
pub struct Counters(Arc<Shared>);

#[derive(Default)]
struct Shared {
    fps: AtomicU32,
    stop: AtomicBool,
}

impl Counters {
    pub fn start() -> Self {
        let c = Counters::default();
        let shared = c.0.clone();
        std::thread::spawn(move || {
            let mut last = 0;
            while !shared.stop.load(Ordering::Relaxed) {
                let text = std::fs::read_to_string(FILE).unwrap_or_default();
                let now = rate(delivered(&text).unwrap_or(0));
                // One odd second does not count.
                if now == last {
                    shared.fps.store(now, Ordering::Relaxed);
                }
                last = now;
                std::thread::sleep(Duration::from_millis(300));
            }
        });
        c
    }

    /// 0 without a signal.
    pub fn fps(&self) -> u32 {
        self.0.fps.load(Ordering::Relaxed)
    }

    pub fn stop(&self) {
        self.0.stop.store(true, Ordering::Relaxed);
    }

    #[cfg(test)]
    pub fn set(&self, fps: u32) {
        self.0.fps.store(fps, Ordering::Relaxed);
    }
}

/// The number behind `VIFPS`.
fn delivered(text: &str) -> Option<u32> {
    text.lines().find_map(|l| {
        let mut words = l.split([' ', '\t', ':']).filter(|w| !w.is_empty());
        if words.next()? != "VIFPS" {
            return None;
        }
        let digits: String = words
            .next()?
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        digits.parse().ok()
    })
}

/// The kernel counts whole pictures in a second, so the count is one off now and then.
fn rate(measured: u32) -> u32 {
    let usual = [25, 30, 50, 60, 24];
    if usual.contains(&measured) {
        return measured;
    }
    usual
        .into_iter()
        .find(|u| u.abs_diff(measured) == 1)
        .unwrap_or(measured)
}

/// Another process that has a video device open, as far as we may see.
pub fn other_user() -> Option<String> {
    let me = std::process::id();
    for process in std::fs::read_dir("/proc").ok()?.flatten() {
        let Some(pid) = process
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        let Ok(files) = std::fs::read_dir(process.path().join("fd")) else {
            continue;
        };
        let video = files.flatten().find_map(|f| {
            let target = std::fs::read_link(f.path()).ok()?;
            let name = target.to_str()?.to_owned();
            (name.starts_with("/dev/cvi-") || name.starts_with("/dev/cvi_vc")).then_some(name)
        });
        if let Some(file) = video
            && pid != me
        {
            let name = std::fs::read_to_string(process.path().join("comm")).unwrap_or_default();
            return Some(format!(
                "process {pid} ({}), which has {file} open",
                name.trim()
            ));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_rate() {
        let text = "[VI BE_Dbg_Info]\nVIPreBERawDbgSts\t:0\nVIDevFPS\t\t:61\nVIFPS\t\t:59\n";
        assert_eq!(delivered(text), Some(59));
        for bad in [
            "",
            "VIFPS",
            "VIFPS :",
            "VIFPS : x",
            "VIDevFPS : 3",
            "VIFPS : 99999999999",
        ] {
            assert_eq!(delivered(bad), None, "{bad}");
        }
    }

    #[test]
    fn small_differences_are_ignored() {
        let expected = [
            (0, 0),
            (1, 1),
            (15, 15),
            (24, 24),
            (26, 25),
            (29, 30),
            (31, 30),
            (59, 60),
            (61, 60),
            (75, 75),
        ];
        for (measured, r) in expected {
            assert_eq!(rate(measured), r, "{measured}");
        }
    }
}
