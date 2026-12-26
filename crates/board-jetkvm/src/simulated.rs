//! Boards for the tests, at the other end of a pseudo terminal. They do what `notes/extension-boards.md` says, with a
//! shorter time between two reports.

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};

#[derive(Default)]
struct State {
    power: bool,
    reset: bool,
    light: bool,
    after: u8,
    gone: bool,
    /// Like a line that is slower than what somebody wants to send.
    deaf: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Atx,
    Dc,
    Silent,
}

pub struct Board {
    path: PathBuf,
    state: Arc<Mutex<State>>,
}

const EVERY: Duration = Duration::from_millis(100);

impl Board {
    pub fn atx() -> Self {
        Board::new(Kind::Atx)
    }

    pub fn dc() -> Self {
        Board::new(Kind::Dc)
    }

    pub fn silent() -> Self {
        Board::new(Kind::Silent)
    }

    fn new(kind: Kind) -> Self {
        let end = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).unwrap();
        grantpt(&end).unwrap();
        unlockpt(&end).unwrap();
        let path: PathBuf = ptsname(&end, Vec::new())
            .unwrap()
            .into_string()
            .unwrap()
            .into();
        // Without anybody at the other end, reading would fail. And it must not send back what it gets.
        let other = crate::port::open(&path, rustix::fs::OFlags::RDWR).unwrap();
        rustix::io::ioctl_fionbio(&end, true).unwrap();
        let state = Arc::new(Mutex::new(State::default()));
        let shared = state.clone();
        std::thread::spawn(move || {
            run(kind, end.into(), &shared);
            drop(other);
        });
        Board { path, state }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn light(&self, lit: bool) {
        self.state.lock().unwrap().light = lit;
    }

    /// The power and reset buttons.
    pub fn down(&self) -> (bool, bool) {
        let s = self.state.lock().unwrap();
        (s.power, s.reset)
    }

    pub fn stop_reading(&self, yes: bool) {
        self.state.lock().unwrap().deaf = yes;
    }

    pub fn pull_out(&self) {
        self.state.lock().unwrap().gone = true;
    }
}

fn run(kind: Kind, mut line: File, state: &Mutex<State>) {
    let (mut text, mut last, mut sent) = (Vec::new(), String::new(), Instant::now());
    // Longer than any test, so that no thread is left for ever.
    let end = Instant::now() + Duration::from_secs(120);
    while Instant::now() < end {
        let mut some = [0; 64];
        if !state.lock().unwrap().deaf
            && let Ok(n) = line.read(&mut some)
        {
            text.extend_from_slice(&some[..n]);
        }
        let mut s = state.lock().unwrap();
        while let Some(n) = text.iter().position(|b| *b == b'\n') {
            let command: Vec<u8> = text.drain(..=n).collect();
            if s.gone {
                continue;
            }
            match (kind, command.as_slice()) {
                (Kind::Atx, b"BTN_PWR_ON\n") | (Kind::Dc, b"PWR_ON\n") => s.power = true,
                (Kind::Atx, b"BTN_PWR_OFF\n") | (Kind::Dc, b"PWR_OFF\n") => s.power = false,
                (Kind::Atx, b"BTN_RST_ON\n") => s.reset = true,
                (Kind::Atx, b"BTN_RST_OFF\n") => s.reset = false,
                (Kind::Dc, b"RESTORE_MODE_OFF\n") => s.after = 0,
                (Kind::Dc, b"RESTORE_MODE_ON\n") => s.after = 1,
                (Kind::Dc, b"RESTORE_MODE_LAST_STATE\n") => s.after = 2,
                _ => {}
            }
        }
        let n = |b: bool| u8::from(b);
        let report = match kind {
            Kind::Atx => format!("1{}{}{}\n", n(!s.light), n(s.reset), n(s.power)),
            Kind::Dc if s.power => format!("1;12000.00;500.25;6003.00;{}\n", s.after),
            Kind::Dc => format!("0;0.00;-0.10;0.00;{}\n", s.after),
            Kind::Silent => String::new(),
        };
        if !s.gone && (report != last && kind == Kind::Atx || sent.elapsed() > EVERY) {
            // A real line does not wait for anybody either.
            let _ = line.write(report.as_bytes());
            (last, sent) = (report, Instant::now());
        }
        drop(s);
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Waits until it is so.
pub fn soon(mut is: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !is() {
        assert!(Instant::now() < end, "it took too long");
        std::thread::sleep(Duration::from_millis(1));
    }
}
