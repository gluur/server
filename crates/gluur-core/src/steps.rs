//! A record of what a test is about to do, for the case that the whole board stops. Each line is on the disk before the next step
//! begins. Without [`open`] nothing is written.

use std::fmt::Display;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::OnceLock;

use rustix::fs::OFlags;
use rustix::time::{ClockId, clock_gettime};

struct Log {
    who: String,
    file: File,
    kernel: Option<File>,
}

static LOG: OnceLock<Log> = OnceLock::new();

/// Both files stay open, so this also works after the role gave up its rights.
pub fn open(path: &Path, who: &str) -> io::Result<()> {
    // Synchronous: a write is only done when the data is on the disk, like a write with `fsync` after it.
    let file = OpenOptions::new()
        .append(true)
        .create(true)
        .custom_flags(OFlags::SYNC.bits() as i32)
        .open(path)?;
    let kernel = OpenOptions::new().write(true).open("/dev/kmsg").ok();
    let _ = LOG.set(Log {
        who: format!("{who} {}", std::process::id()),
        file,
        kernel,
    });
    Ok(())
}

pub fn is_open() -> bool {
    LOG.get().is_some()
}

/// For a signal handler, which may not do more than write.
pub fn file() -> Option<RawFd> {
    LOG.get().map(|l| l.file.as_raw_fd())
}

/// Only to the file.
pub fn record(text: impl Display) {
    if let Some(l) = LOG.get() {
        let t = clock_gettime(ClockId::Monotonic);
        let line = format!(
            "{}.{:03} {}: {text}\n",
            t.tv_sec,
            t.tv_nsec / 1_000_000,
            l.who
        );
        // One write, so that lines of several processes do not mix. A test goes on without its record.
        let _ = (&l.file).write_all(line.as_bytes());
    }
}

/// To the file, and then to standard error.
pub fn note(text: impl Display) {
    if let Some(l) = LOG.get() {
        record(&text);
        let _ = writeln!(io::stderr(), "step  {}: {text}", l.who);
    }
}

/// Also to the kernel log, which takes only a few lines per second from a program.
pub fn mark(text: impl Display) {
    if let Some(l) = LOG.get() {
        note(&text);
        if let Some(mut k) = l.kernel.as_ref() {
            let _ = k.write_all(format!("<5>gluur {}: {text}\n", l.who).as_bytes());
        }
    }
}
