//! Checks the hands of the server from the other side: this computer is the one that they control.

use std::io::Read;
use std::net::SocketAddr;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use gluur_client::{Client, Page};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

use crate::{Report, enter, password};

/// `input_event` of a 64-bit Linux: time, type, code, value.
type Event = (u16, u16, i32);
const KEY: u16 = 1;
const RELATIVE: u16 = 2;
const ABSOLUTE: u16 = 3;
const LEFT: u16 = 272;
/// Enough for a slow emulated computer.
const PATIENCE: Duration = Duration::from_secs(20);

struct Hands {
    r: Report,
    page: Page,
    events: mpsc::Receiver<Event>,
    lines: PathBuf,
    /// What the server said last.
    last: Value,
}

/// Follows all input devices that come from the server.
fn follow_input() -> (usize, mpsc::Receiver<Event>) {
    let (send, events) = mpsc::channel();
    let mut count = 0;
    for i in 0..32 {
        let name = std::fs::read_to_string(format!("/sys/class/input/event{i}/device/name"));
        if !name.is_ok_and(|n| n.contains("Gluur")) {
            continue;
        }
        let mut f = std::fs::File::open(format!("/dev/input/event{i}")).unwrap();
        count += 1;
        let send = send.clone();
        std::thread::spawn(move || {
            let mut b = [0; 24];
            while f.read_exact(&mut b).is_ok() {
                let short = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
                let value = i32::from_le_bytes([b[20], b[21], b[22], b[23]]);
                // 2 is a key that repeats by itself.
                if short(16) != 0 && short(16) != 4 && !(short(16) == KEY && value == 2) {
                    let _ = send.send((short(16), short(18), value));
                }
            }
        });
    }
    (count, events)
}

/// Our disk or CD drive, and never one of the computer itself.
fn block_device(cd: bool) -> Option<String> {
    let mut all = std::fs::read_dir("/sys/block").ok()?.flatten();
    all.find_map(|e| {
        let name = e.file_name().into_string().ok()?;
        let vendor = std::fs::read_to_string(e.path().join("device/vendor")).ok()?;
        let kind = if cd { "sr" } else { "sd" };
        (name.starts_with(kind) && vendor.trim() == "Gluur").then_some(name)
    })
}

/// Our device as the computer sees it.
fn usb_folder() -> Option<PathBuf> {
    let all = std::fs::read_dir("/sys/bus/usb/devices").ok()?.flatten();
    let maker = |p: &PathBuf| std::fs::read_to_string(p.join("manufacturer"));
    all.map(|e| e.path())
        .find(|p| maker(p).is_ok_and(|m| m.trim() == "Gluur"))
}

/// It gets another number each time that it is connected.
fn usb_number() -> Option<String> {
    std::fs::read_to_string(usb_folder()?.join("devnum")).ok()
}

/// As the button of the drive does. The program of the same name is not everywhere.
#[allow(unsafe_code)]
fn eject(node: &str) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let flags = rustix::fs::OFlags::NONBLOCK.bits() as i32;
    let f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(flags)
        .open(node)?;
    // SAFETY: CDROMEJECT from linux/cdrom.h has no argument, so the kernel touches none of our memory.
    unsafe { rustix::ioctl::ioctl(&f, rustix::ioctl::NoArg::<0x5309>::new())? };
    Ok(())
}

/// Waits for something that is not told.
async fn becomes(mut f: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + PATIENCE;
    while Instant::now() < end {
        if f() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

fn shell(command: &str) -> bool {
    let status = Command::new("/bin/sh").args(["-c", command]).status();
    status.is_ok_and(|s| s.success())
}

fn role(name: &str) -> Option<String> {
    std::fs::read_dir("/proc").ok()?.flatten().find_map(|e| {
        let args = std::fs::read(e.path().join("cmdline")).ok()?;
        let mut args = args.split(|b| *b == 0).skip(1);
        let is = args.next() == Some(b"role") && args.next() == Some(name.as_bytes());
        is.then(|| e.file_name().into_string().ok()).flatten()
    })
}

impl Hands {
    async fn send(&mut self, data: &[u8]) {
        self.page
            .send(Message::binary(data.to_vec()))
            .await
            .unwrap();
    }

    async fn ask(&mut self, m: Value) {
        self.page.send(Message::text(m.to_string())).await.unwrap();
    }

    async fn key(&mut self, k: u8) {
        self.send(&[1, 0, k, 0, 0, 0, 0, 0]).await;
    }

    /// Waits until the server says something like this.
    async fn hears(&mut self, what: &str, is: impl Fn(&Value) -> bool) {
        let wait = async {
            loop {
                let m = self.page.next().await.expect("the connection").unwrap();
                let Message::Text(t) = m else { continue };
                let m: Value = serde_json::from_str(&t).unwrap();
                if m["type"] == "control" {
                    self.last = m;
                    if is(&self.last) {
                        return;
                    }
                }
            }
        };
        let ok = tokio::time::timeout(PATIENCE, wait).await.is_ok();
        let more = if ok {
            String::new()
        } else {
            format!(": {}", self.last)
        };
        self.r.check(ok, &format!("{what}{more}"));
    }

    /// The same, and it may have said that already.
    async fn hears_now(&mut self, what: &str, is: impl Fn(&Value) -> bool) {
        if is(&self.last) {
            self.r.check(true, what);
        } else {
            self.hears(what, is).await;
        }
    }

    /// The next events, at most this many.
    async fn events(&self, count: usize, limit: Duration) -> Vec<Event> {
        let (mut got, end) = (Vec::new(), Instant::now() + limit);
        while got.len() < count && Instant::now() < end {
            match self.events.try_recv() {
                Ok(e) => got.push(e),
                Err(_) => tokio::time::sleep(Duration::from_millis(2)).await,
            }
        }
        got
    }

    async fn sees(&mut self, what: &str, wanted: &[Event]) {
        let got = self.events(wanted.len(), PATIENCE).await;
        let ok = got == wanted;
        let more = if ok {
            String::new()
        } else {
            let same = got.iter().zip(wanted).take_while(|(a, b)| a == b).count();
            let near: Vec<_> = got.iter().skip(same.saturating_sub(4)).take(12).collect();
            format!(
                ": {} of {}, wrong after {same}, near {near:?}",
                got.len(),
                wanted.len()
            )
        };
        self.r.check(ok, &format!("{what}{more}"));
    }

    fn level(&self, line: u32) -> u8 {
        let f = self.lines.join(format!("gpio{line}/value"));
        std::fs::read(f).unwrap()[0] - b'0'
    }

    async fn line(&mut self, what: &str, line: u32, level: u8, least: u64, most: u64) {
        let start = Instant::now();
        let ok = becomes(|| self.level(line) == level).await;
        let took = start.elapsed().as_millis() as u64;
        let ok = ok && (least..=most).contains(&took);
        self.r.check(ok, &format!("{what}, after {took} ms"));
    }

    async fn keyboard_and_mice(&mut self) {
        self.key(4).await;
        self.key(0).await;
        self.sees("a key", &[(KEY, 30, 1), (KEY, 30, 0)]).await;
        // Letters that are next to each other, as pasted text.
        let start = Instant::now();
        let mut wanted = Vec::new();
        for _ in 0..200 {
            for (usage, code) in [(4, 30), (22, 31), (7, 32)] {
                self.key(usage).await;
                self.key(0).await;
                wanted.extend([(KEY, code, 1), (KEY, code, 0)]);
            }
        }
        self.sees("a text of 600 letters, complete and in order", &wanted)
            .await;
        println!("info  it took {} ms", start.elapsed().as_millis());
        self.send(&[2, 0, 0, 0x10, 0, 0x20, 0]).await;
        self.sees("a place", &[(ABSOLUTE, 0, 0x1000), (ABSOLUTE, 1, 0x2000)])
            .await;
        self.send(&[2, 1, 0, 0x10, 0, 0x20, 0]).await;
        self.sees("a click there", &[(KEY, LEFT, 1)]).await;
        self.send(&[5, 0, 5, 0xfb, 1]).await;
        let mut got = self.events(4, PATIENCE).await;
        // Newer kernels also tell the wheel in finer steps.
        got.extend(self.events(1, Duration::from_millis(200)).await);
        let has = |e| got.contains(&e);
        let ok = has((RELATIVE, 0, 5)) && has((RELATIVE, 1, -5)) && has((RELATIVE, 8, 1));
        self.r
            .check(ok, &format!("a movement and the wheel: {got:?}"));
        self.r
            .check(has((KEY, LEFT, 0)), "the other mouse lets go of its button");
        let left = self.events(9, Duration::from_millis(300)).await;
        self.r
            .check(left.is_empty(), &format!("nothing else: {left:?}"));
    }

    async fn a_role_dies_with_a_key_down(&mut self) {
        self.key(5).await;
        self.sees("a key goes down", &[(KEY, 48, 1)]).await;
        shell(&format!("kill -9 {}", role("input").unwrap()));
        // It also puts the pointer into the middle, because it cannot know where it was.
        let got = self.events(3, PATIENCE).await;
        let ok = got.contains(&(KEY, 48, 0));
        self.r
            .check(ok, &format!("the next input role lets go of it: {got:?}"));
        self.hears("keyboard and mouse work again", |v| {
            v["ready"] == true && v["usb"] == "ready"
        })
        .await;
    }

    async fn the_cable(&mut self) {
        // The new input role put the pointer into the middle.
        self.events(9, Duration::from_millis(300)).await;
        self.key(6).await;
        self.sees("a key goes down", &[(KEY, 46, 1)]).await;
        // Not a cable, but the computer lets go of the device in the same way.
        let number = usb_folder().unwrap();
        let connect = |how| shell(&format!("echo {how} >{}/authorized", number.display()));
        connect(0);
        self.hears("the cable is out", |v| v["usb"] == "unplugged")
            .await;
        self.key(7).await;
        connect(1);
        self.hears("the cable is in", |v| v["usb"] == "ready").await;
        let mut count = 0;
        let found = becomes(|| {
            (count, self.events) = follow_input();
            count >= 3
        });
        found.await;
        self.key(0).await;
        self.key(8).await;
        self.key(0).await;
        self.sees("only new keys arrive", &[(KEY, 18, 1), (KEY, 18, 0)])
            .await;
    }

    async fn drive(&mut self, c: &mut Client) {
        const SIZE: usize = 3 << 20;
        let data: Vec<u8> = (0..SIZE / 4)
            .flat_map(|i| (i as u32 * 7).to_le_bytes())
            .collect();
        for (name, size) in [("a.iso", SIZE), ("b.img", SIZE), ("small.iso", 4096)] {
            let about = json!({ "name": name, "size": size, "stamp": 1 });
            c.call("POST", "/api/images", Some(about)).await;
            let (_, a) = c
                .part(&format!("/api/images/{name}"), 0, data[..size].to_vec())
                .await;
            self.r
                .check(a["done"] == true, &format!("{name} is on the device"));
        }
        // From one kind to the other and back, always over the same connection.
        let number = usb_number();
        for (name, cd) in [
            ("b.img", false),
            ("a.iso", true),
            ("a.iso", false),
            ("a.iso", true),
        ] {
            self.ask(json!({ "type": "insert", "name": name, "cd": cd }))
                .await;
            self.hears(&format!("{name} is in the drive, as a CD: {cd}"), |v| {
                let d = &v["drive"];
                d["inserted"] == name && d["cd"] == cd && d["problem"].is_null()
            })
            .await;
            let mut read = vec![0; SIZE];
            let same = becomes(|| {
                let Some(d) = block_device(cd) else {
                    return false;
                };
                let f = std::fs::File::open(format!("/dev/{d}"));
                f.is_ok_and(|f| f.read_exact_at(&mut read, 0).is_ok()) && read == data
            })
            .await;
            self.r.check(same, "the computer reads the same bytes");
            if !cd {
                let d = block_device(false).unwrap_or_default();
                let ro = std::fs::read_to_string(format!("/sys/block/{d}/ro"));
                self.r
                    .check(ro.is_ok_and(|r| r.trim() == "1"), "it cannot write");
            }
            let node = format!("/dev/{}", block_device(cd).unwrap_or_default());
            let open = std::fs::File::open(&node);
            self.r.check(open.is_ok(), "the computer uses the drive");
            self.ask(json!({ "type": "eject" })).await;
            self.hears("the drive is locked and keeps the image", |v| {
                v["drive"]["problem"] == "locked" && v["drive"]["inserted"] == name
            })
            .await;
            drop(open);
            if cd {
                let done = eject(&node);
                self.r
                    .check(done.is_ok(), &format!("the eject button: {done:?}"));
                self.hears("the computer ejects the CD", |v| {
                    v["drive"]["inserted"].is_null()
                })
                .await;
                continue;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
            self.ask(json!({ "type": "eject" })).await;
            self.hears("we eject the disk", |v| {
                v["drive"]["inserted"].is_null() && v["drive"]["problem"].is_null()
            })
            .await;
        }
        let same = usb_number() == number && number.is_some();
        self.r.check(same, "all that over one connection");
        self.ask(json!({ "type": "insert", "name": "small.iso", "cd": true }))
            .await;
        self.hears("too small for a CD", |v| v["drive"]["problem"] == "cdSize")
            .await;
        // The kernel opens an image with the rights of the drive role, and they are not enough here.
        use std::os::unix::fs::PermissionsExt;
        let file = Path::new("state/web/images/a.iso");
        if file.exists() {
            std::fs::set_permissions(file, PermissionsExt::from_mode(0o600)).unwrap();
            self.ask(json!({ "type": "insert", "name": "a.iso", "cd": false }))
                .await;
            self.hears("an image that only its owner may read is refused", |v| {
                v["drive"]["problem"] == "image" && v["drive"]["inserted"].is_null()
            })
            .await;
        }
        self.ask(json!({ "type": "insert", "name": "b.img", "cd": false }))
            .await;
        self.hears("another one still works", |v| {
            v["drive"]["inserted"] == "b.img" && v["drive"]["problem"].is_null()
        })
        .await;
    }

    async fn light(&mut self) {
        // As if the computer goes off and then sleeps: 1 is off.
        let light = self.lines.join("gpio504/value");
        std::fs::write(&light, "1").unwrap();
        self.hears("the computer is off", |v| v["power"]["computer"] == "off")
            .await;
        let blinking = format!(
            "for i in 1 2 3 4 5 6 7 8; do echo $((i % 2)) >{}; sleep 1; done",
            light.display()
        );
        let mut blinks = Command::new("/bin/sh")
            .args(["-c", &blinking])
            .spawn()
            .unwrap();
        self.hears("the light blinks", |v| v["power"]["computer"] == "blinking")
            .await;
        blinks.wait().unwrap();
        self.hears("the computer is on", |v| v["power"]["computer"] == "on")
            .await;
    }

    /// The button must come up again whatever happens to our processes.
    async fn power(&mut self) {
        self.ask(json!({ "type": "press", "press": "short" })).await;
        self.line("the power button goes down", 503, 1, 0, 1000)
            .await;
        self.line("and up", 503, 0, 100, 1500).await;
        tokio::time::sleep(Duration::from_secs(3)).await;
        for (how, most) in [("-9", 300), ("-STOP", 9000)] {
            self.ask(json!({ "type": "press", "press": "long" })).await;
            self.line("a long press begins", 503, 1, 0, 5000).await;
            let process = role("input").unwrap();
            shell(&format!("kill {how} {process}"));
            let what = format!("the button comes up when the input role gets {how}");
            self.line(&what, 503, 0, 0, most).await;
            self.hears("there is a new input role", |v| {
                v["ready"] == true && v["power"].is_object()
            })
            .await;
            let new = becomes(|| role("input").is_some_and(|p| p != process)).await;
            self.r.check(new, "it is another process");
        }
    }

    /// Last, because the server is gone after this.
    async fn the_start_process_dies(&mut self) {
        self.ask(json!({ "type": "press", "press": "long" })).await;
        self.line("a long press begins", 503, 1, 0, 5000).await;
        shell("kill -9 $(cat server.pid)");
        self.line(
            "the button comes up when the starting process dies",
            503,
            0,
            0,
            500,
        )
        .await;
        let gone = becomes(|| ["web", "input", "drive"].iter().all(|r| role(r).is_none())).await;
        self.r.check(gone, "all roles are gone");
    }
}

/// 2000 letters in 40 lines, each with its number, so that a missing letter is easy to find.
async fn letters(h: &mut Hands) {
    for line in 0..40u8 {
        // 1 to 9 are the codes 30 to 38, and 0 is 39.
        let digit = |d: u8| if d == 0 { 39 } else { 29 + d };
        let mut keys = vec![digit(line / 10), digit(line % 10)];
        keys.extend((0..47).map(|i| 4 + (i + line) % 26));
        keys.push(40);
        for k in keys {
            h.key(k).await;
            h.key(0).await;
        }
    }
}

/// `part` is what to do: `all` in tools/test-hands.sh, and the others in tools/card-hands.sh.
pub async fn run(address: SocketAddr, code: &str, lines: &Path, part: &str) -> u32 {
    let mut r = Report {
        failed: 0,
        expected: 0.0,
    };
    let Some(mut c) = enter(address, code, &password()).await else {
        r.check(false, "no login");
        return r.failed;
    };
    let mut events = mpsc::channel().1;
    let (all, attached) = (part == "all", part == "all" || part == "attached");
    if attached {
        let mut count = 0;
        becomes(|| {
            (count, events) = follow_input();
            count >= 3
        })
        .await;
        r.check(count >= 3, &format!("{count} input devices"));
    }
    let page = c.page().await;
    let mut h = Hands {
        r,
        page,
        events,
        lines: lines.into(),
        last: Value::Null,
    };
    h.hears("the page has control", |v| {
        v["mine"] == true && v["ready"] == true
    })
    .await;
    if attached {
        h.hears_now("USB and drive are there", |v| {
            v["usb"] == "ready" && v["drive"].is_object()
        })
        .await;
        h.keyboard_and_mice().await;
    }
    if all {
        h.a_role_dies_with_a_key_down().await;
        h.the_cable().await;
        h.light().await;
    }
    if attached {
        h.drive(&mut c).await;
    }
    if part == "letters" {
        letters(&mut h).await;
        println!(
            "info  look at the computer: 40 lines of 49 characters, the first two are the number of the line"
        );
        tokio::time::sleep(Duration::from_secs(45)).await;
    }
    if part == "hold" {
        h.ask(json!({ "type": "press", "press": "long" })).await;
        h.line("a long press begins", 503, 1, 0, 5000).await;
    }
    if all || part == "buttons" {
        h.power().await;
        h.the_start_process_dies().await;
    }
    h.r.failed
}
