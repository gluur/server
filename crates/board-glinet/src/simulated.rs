//! The extension for the tests, at the other end of a pseudo terminal. It does what `notes/extension-boards.md` says.

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};

#[derive(Default)]
struct State {
    pressed: Vec<String>,
    light: u8,
    updated: bool,
    gone: bool,
}

pub struct Board {
    path: PathBuf,
    state: Arc<Mutex<State>>,
}

impl Board {
    pub fn new() -> Self {
        let end = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).unwrap();
        grantpt(&end).unwrap();
        unlockpt(&end).unwrap();
        let path: PathBuf = ptsname(&end, Vec::new())
            .unwrap()
            .into_string()
            .unwrap()
            .into();
        // Without anybody at the other end, reading would fail. And it must not send back what it gets.
        let other = board_jetkvm::port::open(&path, rustix::fs::OFlags::RDWR).unwrap();
        rustix::io::ioctl_fionbio(&end, true).unwrap();
        let state = Arc::new(Mutex::new(State::default()));
        let shared = state.clone();
        std::thread::spawn(move || {
            run(end.into(), &shared);
            drop(other);
        });
        Board { path, state }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn light(&self, says: u8) {
        self.state.lock().unwrap().light = says;
    }

    pub fn pressed(&self) -> Vec<String> {
        self.state.lock().unwrap().pressed.clone()
    }

    pub fn was_updated(&self) -> bool {
        self.state.lock().unwrap().updated
    }

    pub fn pull_out(&self) {
        self.state.lock().unwrap().gone = true;
    }
}

fn run(mut line: File, state: &Mutex<State>) {
    let mut text = Vec::new();
    // Longer than any test, so that no thread is left for ever.
    let end = Instant::now() + Duration::from_secs(120);
    while Instant::now() < end {
        let mut some = [0; 64];
        if let Ok(n) = line.read(&mut some) {
            text.extend_from_slice(&some[..n]);
        }
        while let Some(n) = text.iter().position(|b| *b == b'\n') {
            let command: Vec<u8> = text.drain(..=n).collect();
            let command = String::from_utf8_lossy(&command[..n]).into_owned();
            let mut s = state.lock().unwrap();
            if s.gone {
                continue;
            }
            let word = command.split(' ').next().unwrap_or("");
            let mut answer = format!("RCV: {word}\r\n");
            match word {
                "GET_POWER_STATE" => answer.push_str(&format!("{}\r\n", s.light)),
                "POWER_SW" | "POWER_SW_FORCE" | "POWER_RESET" => s.pressed.push(command),
                "UPDATE" => s.updated = true,
                _ => {}
            }
            let _ = line.write(answer.as_bytes());
        }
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
