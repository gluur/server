//! The other end of the serial line of a JetKVM, for a test of the whole server: an ATX board as in `notes/extension-boards.md`.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::time::{Duration, Instant};

use rustix::fs::{Mode, OFlags};
use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
use rustix::termios::{OptionalActions, tcgetattr, tcsetattr};

/// Ends only when it is killed. The buttons and the light are files as `hands` wants them, and `line` leads to the serial line. While
/// there is a file `gone`, the board is not connected.
pub fn run(folder: &Path) -> io::Result<()> {
    let end = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY)?;
    grantpt(&end)?;
    unlockpt(&end)?;
    let name = ptsname(&end, Vec::new())?.into_string();
    let name = name.map_err(io::Error::other)?;
    // Without anybody at the other end, reading fails. And it must not send back what it gets.
    let other = rustix::fs::open(&name, OFlags::RDWR | OFlags::NOCTTY, Mode::empty())?;
    let mut set = tcgetattr(&other)?;
    set.make_raw();
    tcsetattr(&other, OptionalActions::Now, &set)?;
    rustix::io::ioctl_fionbio(&end, true)?;
    let mut line = File::from(end);

    for (n, level) in [(503, "0\n"), (505, "0\n"), (504, "0\n")] {
        let place = folder.join(format!("gpio{n}"));
        std::fs::create_dir_all(&place)?;
        std::fs::write(place.join("value"), level)?;
    }
    let value = |n: u32| folder.join(format!("gpio{n}/value"));
    let open = |n| File::options().write(true).open(value(n));
    let outputs = [open(503)?, open(505)?];
    std::os::unix::fs::symlink(&name, folder.join("line"))?;

    let mut down = [false; 2];
    let (mut text, mut last, mut sent) = (Vec::new(), String::new(), Instant::now());
    loop {
        let mut some = [0; 64];
        if let Ok(n) = line.read(&mut some) {
            text.extend_from_slice(&some[..n]);
        }
        let gone = folder.join("gone").exists();
        while let Some(n) = text.iter().position(|b| *b == b'\n') {
            let command: Vec<u8> = text.drain(..=n).collect();
            match command.as_slice() {
                _ if gone => {}
                b"BTN_PWR_ON\n" => down[0] = true,
                b"BTN_PWR_OFF\n" => down[0] = false,
                b"BTN_RST_ON\n" => down[1] = true,
                b"BTN_RST_OFF\n" => down[1] = false,
                _ => {}
            }
        }
        for (f, d) in outputs.iter().zip(down) {
            f.write_all_at(&[b'0' + u8::from(d)], 0)?;
        }
        let dark = std::fs::read(value(504))?.first() == Some(&b'1');
        let digit = u8::from;
        let report = format!("1{}{}{}\n", digit(dark), digit(down[1]), digit(down[0]));
        if !gone && (report != last || sent.elapsed() >= Duration::from_secs(1)) {
            // A real line does not wait for anybody either.
            let _ = line.write(report.as_bytes());
            (last, sent) = (report, Instant::now());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}
