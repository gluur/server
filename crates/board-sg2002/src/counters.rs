//! What the kernel tells about the video input and its users.

use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use gluur_core::steps;

const FILE: &str = "/proc/cvitek/vi_dbg";

/// Pictures per second that arrive, measured by the kernel. Reading that takes about a second, so a thread does it.
#[derive(Default)]
pub struct Counters {
    shared: Arc<Shared>,
    /// Until the thread has it.
    file: Option<File>,
    thread: Option<JoinHandle<()>>,
}

#[derive(Default)]
struct Shared {
    fps: AtomicU32,
    stop: AtomicBool,
}

impl Counters {
    /// With `hold`, reading starts later, with `start`.
    pub fn open(hold: bool) -> io::Result<Self> {
        let mut c = Self::default();
        if hold {
            c.file = Some(File::open(FILE)?);
        } else {
            c.read(|| std::fs::read_to_string(FILE).unwrap_or_default());
        }
        Ok(c)
    }

    pub fn start(&mut self) {
        if let Some(file) = self.file.take() {
            self.read(move || again(&file));
        }
    }

    fn read(&mut self, text: impl Fn() -> String + Send + 'static) {
        let shared = self.shared.clone();
        self.thread = Some(std::thread::spawn(move || {
            let mut last = 0;
            let mut first = true;
            while !shared.stop.load(Ordering::Relaxed) {
                if first {
                    steps::note("first read of the video input counters");
                }
                let now = rate(delivered(&text()).unwrap_or(0));
                if std::mem::take(&mut first) {
                    steps::note(format!("read, {now} pictures/s"));
                }
                // One odd second does not count.
                if now == last {
                    shared.fps.store(now, Ordering::Relaxed);
                }
                last = now;
                std::thread::sleep(Duration::from_millis(300));
            }
        }));
    }

    /// 0 without a signal.
    pub fn fps(&self) -> u32 {
        self.shared.fps.load(Ordering::Relaxed)
    }

    /// Waits until nothing reads any more, which takes up to about a second: the kernel must not look at the video input for us while its
    /// device closes.
    pub fn stop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }

    /// Lets the thread go on. Only for a test.
    pub fn leave(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        self.thread = None;
    }

    #[cfg(test)]
    pub fn copy(&self) -> Self {
        Counters {
            shared: self.shared.clone(),
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub fn set(&self, fps: u32) {
        self.shared.fps.store(fps, Ordering::Relaxed);
    }
}

/// Reads a file of the kernel from the start. It is made anew each time.
fn again(file: &File) -> String {
    let mut text = Vec::new();
    let mut part = [0; 4096];
    while let Ok(n @ 1..) = file.read_at(&mut part, text.len() as u64) {
        text.extend_from_slice(&part[..n]);
    }
    String::from_utf8_lossy(&text).into_owned()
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
    fn a_file_is_read_again_from_the_start() {
        let file = File::open("/proc/self/status").unwrap();
        for _ in 0..2 {
            assert!(again(&file).starts_with("Name:"));
        }
    }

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
