//! Writes to the keyboard and the mice without the server, and shows what the kernel answers in each state of the computer.
//! s8-host-control.md, 8: tests 4, 5 and 12.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::OFlags;

const PAUSE: Duration = Duration::from_millis(100);

fn read(path: &str) -> String {
    std::fs::read_to_string(path).map_or_else(|e| e.to_string(), |s| s.trim().into())
}

fn write(node: &mut File, length: usize) -> String {
    let zero = Timespec::default();
    let mut fds = [PollFd::new(node, PollFlags::OUT)];
    let ready = poll(&mut fds, Some(&zero)).is_ok() && !fds[0].revents().is_empty();
    let answer = match node.write(&vec![0; length]) {
        Ok(_) => "accepted".into(),
        Err(e) => format!("error {}", e.raw_os_error().unwrap_or(0)),
    };
    format!("{answer}, poll {}", if ready { "ready" } else { "waits" })
}

/// One line for each change. Only reports with nothing pressed are written, and to a sleeping computer only with `wake`.
pub fn run(time: Duration, wake: bool) -> std::io::Result<()> {
    let mut controllers = std::fs::read_dir("/sys/class/udc")?.flatten();
    let c = controllers
        .next()
        .ok_or(std::io::ErrorKind::NotFound)?
        .path();
    let c = c.display();
    let mut nodes = Vec::new();
    for (name, length) in [("keyboard", 8), ("relative", 4)] {
        let number = read(&format!(
            "/sys/kernel/config/usb_gadget/gluur/functions/hid.{name}/dev"
        ));
        let node = (0..4).map(|i| format!("hidg{i}"));
        let node = node
            .into_iter()
            .find(|n| read(&format!("/sys/class/hidg/{n}/dev")) == number);
        let node =
            node.ok_or_else(|| std::io::Error::other(format!("no device file for {name}")))?;
        let flags = OFlags::NONBLOCK.bits() as i32;
        let f = OpenOptions::new()
            .write(true)
            .custom_flags(flags)
            .open(format!("/dev/{node}"))?;
        nodes.push((name, length, f));
    }
    let start = Instant::now();
    let (mut last, mut since, mut count) = (String::new(), Duration::ZERO, 0);
    while start.elapsed() < time {
        // The second name is the one of newer kernels.
        let names = ["gadget", "gadget.0"].map(|g| format!("{c}/device/{g}/suspended"));
        let sleeps = std::fs::read_to_string(&names[0])
            .map_or_else(|_| read(&names[1]), |s| s.trim().into());
        let mut line = format!("state {}, suspended {sleeps}", read(&format!("{c}/state")));
        for (name, length, f) in &mut nodes {
            let answer = if sleeps != "1" || (wake && *name == "keyboard") {
                write(f, *length)
            } else {
                "not tried".into()
            };
            line += &format!("; {name}: {answer}");
        }
        if line != last {
            if count > 0 {
                println!("info  {count} times until {:.1} s", since.as_secs_f64());
            }
            println!("info  from {:.1} s: {line}", start.elapsed().as_secs_f64());
            (last, count) = (line, 0);
        }
        count += 1;
        since = start.elapsed();
        std::thread::sleep(PAUSE);
    }
    println!("info  {count} times until the end");
    Ok(())
}
