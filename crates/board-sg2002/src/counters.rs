//! What the kernel tells about the video input and its users.

use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use gluur_core::sizes::Size;
use gluur_core::steps;

const FILE: &str = "/proc/cvitek/vi_dbg";

/// Pictures per second that arrive, measured by the kernel. Reading that takes about a second, so a thread does it.
#[derive(Default)]
pub struct Counters {
    shared: Arc<Shared>,
    /// Until the thread has it.
    file: Option<File>,
    /// Pictures that were captured when that was last looked up.
    count: Option<u32>,
    thread: Option<JoinHandle<()>>,
}

#[derive(Default)]
struct Shared {
    fps: AtomicU32,
    /// The first measurement is complete.
    measured: AtomicBool,
    captured: AtomicBool,
    /// The computer sends something, also if no picture comes out of it.
    starts: AtomicBool,
    /// Pictures came at the last reading. That is known sooner than how many.
    arrive: AtomicBool,
    /// The other size that the computer sends, at the last reading.
    source: Mutex<Option<Source>>,
    stop: AtomicBool,
}

/// A size that the driver measured, because the one that is set gives no pictures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Source {
    pub size: Size,
    /// The reading before said the same. Width and height can change between their two lines.
    pub twice: bool,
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

    /// Call before capture starts, for [`Counters::captured`]. It takes about a second.
    pub fn begin(&mut self) {
        self.shared.captured.store(false, Ordering::Relaxed);
        if let Some(file) = &self.file {
            self.count = value(&again(file), CAPTURED);
        }
    }

    /// Whether at least one complete picture was captured since [`Counters::begin`]. s6-capture-stop.md, 6.
    pub fn captured(&self) -> bool {
        self.shared.captured.load(Ordering::Relaxed)
    }

    pub fn set_captured(&self) {
        self.shared.captured.store(true, Ordering::Relaxed);
    }

    pub fn start(&mut self) {
        if let Some(file) = self.file.take() {
            self.read(move || again(&file));
        }
    }

    fn read(&mut self, text: impl Fn() -> String + Send + 'static) {
        let shared = self.shared.clone();
        let mut count = self.count;
        self.thread = Some(std::thread::spawn(move || {
            let mut last = 0;
            let mut first = true;
            let mut reads = 0;
            let mut started = None;
            while !shared.stop.load(Ordering::Relaxed) {
                if first {
                    steps::note("first read of the video input counters");
                }
                let text = text();
                let new = value(&text, CAPTURED);
                if count.zip(new).is_some_and(|(old, new)| new > old) {
                    shared.captured.store(true, Ordering::Relaxed);
                }
                count = new.or(count);
                let begun = value(&text, STARTS);
                if let Some((old, new)) = started.zip(begun) {
                    shared.starts.store(new != old, Ordering::Relaxed);
                }
                let size = source(&text, started);
                if let Ok(mut s) = shared.source.lock() {
                    let before = s.map(|s| s.size);
                    *s = size.map(|size| Source {
                        size,
                        twice: before == Some(size),
                    });
                }
                started = begun;
                let now = rate(value(&text, DELIVERED).unwrap_or(0));
                if std::mem::take(&mut first) {
                    steps::note(format!("read, {now} pictures/s"));
                }
                shared.arrive.store(now > 0, Ordering::Relaxed);
                // One odd second does not count.
                reads += 1;
                if settled(now, last, reads) {
                    shared.fps.store(now, Ordering::Relaxed);
                    shared.measured.store(true, Ordering::Relaxed);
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

    /// Whether pictures came lately.
    pub fn arrive(&self) -> bool {
        self.shared.arrive.load(Ordering::Relaxed)
    }

    /// Whether the computer sends something.
    pub fn starts(&self) -> bool {
        self.shared.starts.load(Ordering::Relaxed)
    }

    /// The size that the computer sends, if the driver measures it and it is not the one that is set.
    pub fn source(&self) -> Option<Source> {
        self.shared.source.lock().map_or(None, |s| *s)
    }

    /// Whether [`Counters::fps`] means something yet.
    pub fn measured(&self) -> bool {
        self.shared.measured.load(Ordering::Relaxed)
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
    pub fn set_starts(&self, starts: bool) {
        self.shared.starts.store(starts, Ordering::Relaxed);
    }

    #[cfg(test)]
    pub fn set_source(&self, source: Option<Source>) {
        *self.shared.source.lock().unwrap() = source;
    }

    #[cfg(test)]
    pub fn set(&self, fps: u32) {
        self.shared.fps.store(fps, Ordering::Relaxed);
        self.shared.measured.store(true, Ordering::Relaxed);
    }
}

/// Whether to believe this reading. A rate that never stays the same must not look like no signal for ever.
fn settled(now: u32, last: u32, reads: u32) -> bool {
    (reads > 1 && now == last) || (reads == 5 && now > 0)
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

/// Pictures per second that the video input passes on, all that it captured, and all whose start arrived. If only the last one rises, the
/// computer uses another size. video-interface.md, 5.6 and 5.8.
const DELIVERED: &str = "VIFPS";
const CAPTURED: &str = "VIPreFECh0Cnt";
const STARTS: &str = "VISofCh0Cnt";

/// The size that is set, and the one that the driver measured. Older drivers do not have the second one.
const SET: [&str; 2] = ["VIInImgWidth", "VIInImgHeight"];
const MEASURED: [&str; 2] = ["VISrcImgWidth", "VISrcImgHeight"];

/// The measured size, if it counts: `started` is the number of pictures whose start had arrived at the reading before. Without a signal the
/// driver still shows an old size.
fn source(text: &str, started: Option<u32>) -> Option<Size> {
    let size = |[w, h]: [&str; 2]| {
        let side = |name| u16::try_from(value(text, name)?).ok();
        Some(Size::new(side(w)?, side(h)?))
    };
    let (set, measured) = (size(SET)?, size(MEASURED)?);
    let sends = value(text, STARTS)? > started?;
    let known = measured.width > 0 && measured.height > 0 && measured != set;
    (sends && known && value(text, DELIVERED)? == 0).then_some(measured)
}

/// The number behind this name.
fn value(text: &str, name: &str) -> Option<u32> {
    text.lines().find_map(|l| {
        let mut words = l.split([' ', '\t', ':']).filter(|w| !w.is_empty());
        words.find(|w| *w == name)?;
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
    fn one_reading_is_not_enough() {
        assert!(!settled(0, 0, 1) && !settled(60, 0, 1) && !settled(60, 37, 2));
        assert!(settled(0, 0, 2) && settled(60, 60, 3) && settled(58, 56, 5));
        assert!(!settled(0, 60, 5));
    }

    #[test]
    fn a_file_is_read_again_from_the_start() {
        let file = File::open("/proc/self/status").unwrap();
        for _ in 0..2 {
            assert!(again(&file).starts_with("Name:"));
        }
    }

    #[test]
    fn a_captured_picture_is_noticed() {
        let path = std::env::temp_dir().join(format!("gluur-counters-{}", std::process::id()));
        let write =
            |n| std::fs::write(&path, format!("VIFPS : 60\nVIPreFECh0Cnt : {n:03}\n")).unwrap();
        write(100);
        let mut c = Counters {
            file: Some(File::open(&path).unwrap()),
            ..Counters::default()
        };
        c.set_captured();
        c.begin();
        c.start();
        std::thread::sleep(Duration::from_millis(400));
        assert!(!c.captured(), "nothing was captured since");
        assert!(!c.starts());
        let starts =
            |n| std::fs::write(&path, format!("VISofCh0Cnt : {n}\nVIPreFECh0Cnt : 101\n")).unwrap();
        starts(8);
        std::thread::sleep(Duration::from_millis(400));
        assert!(c.captured());
        starts(9);
        std::thread::sleep(Duration::from_millis(310));
        assert!(c.starts());
        c.stop();
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn reads_the_rate() {
        let text = "[VI BE_Dbg_Info]\nVIPreBERawDbgSts\t:0\nVIDevFPS\t\t:61\nVIFPS\t\t:59\n";
        assert_eq!(value(text, DELIVERED), Some(59));
        assert_eq!(value("VIPreFECh0Cnt\t\t:7\n", CAPTURED), Some(7));
        for bad in [
            "",
            "VIFPS",
            "VIFPS :",
            "VIFPS : x",
            "VIDevFPS : 3",
            "VIFPS : 99999999999",
        ] {
            assert_eq!(value(bad, DELIVERED), None, "{bad}");
        }
    }

    /// As the driver writes it.
    fn driver(set: (u32, u32), measured: (u32, u32), fps: u32, starts: u32) -> String {
        format!(
            "VIInImgWidth\t\t:{:4}\nVIInImgHeight\t\t:{:4}\nVISrcImgWidth\t\t:{:4}\nVISrcImgHeight\t\t:{:4}\nVIFPS\t\t\t:{fps:4}\nVISofCh0Cnt\t\t:{starts:4}\n",
            set.0, set.1, measured.0, measured.1
        )
    }

    #[test]
    fn a_measured_size_counts_only_when_it_is_valid() {
        let hd = (1920, 1080);
        let good = driver(hd, (1366, 768), 0, 8);
        let odd = Some(Size::new(1366, 768));
        assert_eq!(source(&good, Some(7)), odd);
        // No signal: the count stays. And after one reading nobody knows.
        assert_eq!(source(&good, Some(8)), None);
        assert_eq!(source(&good, None), None);
        for (what, text) in [
            ("both 0", driver(hd, (0, 0), 0, 8)),
            ("no width", driver(hd, (0, 768), 0, 8)),
            ("no height", driver(hd, (1366, 0), 0, 8)),
            ("the size that is set", driver(hd, hd, 0, 8)),
            ("pictures come", driver(hd, (1366, 768), 59, 8)),
            ("too large", driver(hd, (70000, 768), 0, 8)),
            ("an older driver", good.replace("VISrc", "VIOther")),
            ("half of it", good.replace("VISrcImgHeight", "VIOther")),
            ("nothing is set", good.replace("VIInImg", "VIOther")),
            ("no count", good.replace("VISofCh0Cnt", "VIOther")),
            ("no rate", good.replace("VIFPS", "VIOther")),
            ("capture does not run", String::new()),
        ] {
            assert_eq!(source(&text, Some(7)), None, "{what}");
        }
        // Any spaces and tabs around the colon.
        for between in [":", " : ", "\t \t:\t  ", "\t\t:   "] {
            let text = good
                .lines()
                .map(|l| {
                    let (name, number) = l.split_once(':').unwrap();
                    format!("{}{between}{}  \n", name.trim(), number.trim())
                })
                .collect::<String>();
            assert_eq!(source(&text, Some(7)), odd, "{between:?}");
        }
    }

    #[test]
    fn each_reading_says_whether_the_size_is_the_same_as_before() {
        let (hd, a, b) = ((1920, 1080), (1366, 768), (1280, 768));
        // The third one is from the middle of a change.
        let texts = [
            driver(hd, a, 0, 1),
            driver(hd, a, 0, 2),
            driver(hd, b, 0, 3),
            driver(hd, a, 0, 4),
            driver(hd, a, 0, 5),
            driver(hd, a, 0, 5),
        ];
        let (next, turn) = std::sync::mpsc::channel::<String>();
        let mut c = Counters::default();
        let (asks, asked) = std::sync::mpsc::channel();
        c.read(move || {
            // What came before is done now.
            let _ = asks.send(());
            turn.recv().unwrap_or_default()
        });
        asked.recv().unwrap();
        let mut seen = Vec::new();
        for t in texts {
            next.send(t).unwrap();
            asked.recv().unwrap();
            seen.push(c.source().map(|s| (u32::from(s.size.width), s.twice)));
        }
        drop(next);
        c.stop();
        let wanted = [
            None,
            Some((1366, false)),
            Some((1280, false)),
            Some((1366, false)),
            Some((1366, true)),
            None,
        ];
        assert_eq!(seen, wanted);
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
