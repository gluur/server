//! Checks the hands of the server from the other side: this computer is the one that they control.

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

use crate::attached::{ABSOLUTE, Computer, Event, Fault, INPUTS, KEY, RELATIVE, RESTORE, all_held};
use crate::{Report, enter, password};

const LEFT: u16 = 272;
/// The line of the power button on its GPIO chip. The light is line 24.
const POWER: u32 = 23;
/// Enough for a slow emulated computer.
const PATIENCE: Duration = Duration::from_secs(20);

struct Hands {
    r: Report,
    page: Page,
    events: mpsc::Receiver<Event>,
    lines: PathBuf,
    computer: Option<Computer>,
    /// Nothing is typed unless this computer has taken all input devices of the server.
    guarded: bool,
    /// What the server said last.
    last: Value,
}

/// Takes the keyboard and the mice of the server as soon as they are there. Without them nothing may be typed.
async fn take(r: &mut Report, computer: &Computer) -> Option<mpsc::Receiver<Event>> {
    let end = Instant::now() + PATIENCE;
    loop {
        let e = match computer.take() {
            Ok(t) => {
                let names = t.names.join(", ");
                let events = t.follow();
                r.check(
                    true,
                    &format!("{names} are ours, and only this test hears them"),
                );
                return Some(events);
            }
            Err(Fault::NotYet(_)) if Instant::now() < end => {
                tokio::time::sleep(Duration::from_millis(20)).await;
                continue;
            }
            Err(Fault::NotYet(e) | Fault::Refused(e)) => e,
        };
        r.check(false, &format!("{e}. Nothing was typed"));
        return None;
    }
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
        assert!(
            !self.guarded || all_held(),
            "the input devices are gone, so nothing more is typed"
        );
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
        let ok = self.wait_for(PATIENCE, is).await;
        let more = if ok {
            String::new()
        } else {
            format!(": {}", self.last)
        };
        self.r.check(ok, &format!("{what}{more}"));
    }

    async fn wait_for(&mut self, limit: Duration, is: impl Fn(&Value) -> bool) -> bool {
        let wait = async {
            loop {
                let m = self.page.next().await.expect("the connection").unwrap();
                let Message::Text(t) = m else { continue };
                let m: Value = serde_json::from_str(&t).unwrap();
                gluur_client::heard(&mut self.page, &m).await;
                if m["type"] == "control" {
                    self.last = m;
                    if is(&self.last) {
                        return;
                    }
                }
            }
        };
        tokio::time::timeout(limit, wait).await.is_ok()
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
        self.sees_in(what, wanted, PATIENCE).await;
    }

    async fn sees_in(&mut self, what: &str, wanted: &[Event], limit: Duration) {
        let got = self.events(wanted.len(), limit).await;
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

    fn computer(&self) -> &Computer {
        self.computer.as_ref().expect("the numbers")
    }

    async fn keyboard_and_mice(&mut self) {
        // The input role puts the pointer into the middle.
        self.events(9, Duration::from_millis(300)).await;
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

    fn caps(&self, on: bool) {
        self.computer().caps(on).expect("the light");
    }

    /// Waits until a text has ended, and says how.
    async fn text_ends(&mut self) -> String {
        let wait = async {
            loop {
                let m = gluur_client::text(&mut self.page, "typing").await;
                if let Some(end) = m["end"].as_str() {
                    return end.to_owned();
                }
            }
        };
        let end = tokio::time::timeout(PATIENCE, wait).await;
        end.unwrap_or_else(|_| "it never ended".into())
    }

    /// The kernel of this computer sends real reports about the lights. What Caps Lock does with letters is not its business here: this test
    /// has taken the keyboard, so the test is the one that switches it.
    async fn caps_lock(&mut self) {
        const CAPS: [Event; 2] = [(KEY, 58, 1), (KEY, 58, 0)];
        let letters = [(KEY, 30, 1), (KEY, 30, 0), (KEY, 48, 1), (KEY, 48, 0)];
        println!(
            "info  what the kernel said by itself: {}",
            self.last["locks"]
        );
        // It says only what is new.
        self.caps(true);
        self.hears_now("Caps Lock is on", |v| v["locks"]["caps"] == true)
            .await;
        let paste = |id| json!({ "type": "paste", "id": id, "layout": "us", "text": "ab" });
        self.ask(paste(1)).await;
        self.sees("Caps Lock is pressed before a text", &CAPS).await;
        let early = self.events(1, Duration::from_millis(300)).await;
        self.r.check(
            early.is_empty(),
            &format!("nothing is typed before the computer says that it is off: {early:?}"),
        );
        self.caps(false);
        self.sees("then the text comes", &letters).await;
        self.sees("and Caps Lock again", &CAPS).await;
        self.caps(true);
        let end = self.text_ends().await;
        self.r
            .check(end == "done", &format!("the text is done: {end}"));

        // A computer that does not listen to this key.
        self.ask(paste(2)).await;
        self.sees("Caps Lock is pressed before the next text", &CAPS)
            .await;
        let end = self.text_ends().await;
        let more = self.events(1, Duration::from_millis(300)).await;
        self.r.check(
            end == "caps" && more.is_empty(),
            &format!("it does not go off, so nothing is typed: {end} {more:?}"),
        );
        self.caps(false);
        self.hears("Caps Lock is off", |v| v["locks"]["caps"] == false)
            .await;
        self.ask(paste(3)).await;
        self.sees("without Caps Lock there is only the text", &letters)
            .await;
        let end = self.text_ends().await;
        self.r.check(end == "done", &format!("it is done: {end}"));
        self.caps(true);
        self.hears("Caps Lock is on", |v| v["locks"]["caps"] == true)
            .await;
    }

    /// A new input role does not know what the computer said before, and a computer says nothing twice.
    async fn a_computer_that_does_not_say_it(&mut self) {
        self.hears_now("nobody knows whether Caps Lock is on", |v| {
            v["usb"] == "ready" && v["locks"].is_null()
        })
        .await;
        self.ask(json!({ "type": "paste", "id": 4, "layout": "us", "text": "ab" }))
            .await;
        self.events(9, Duration::from_millis(1500)).await;
        let end = self.text_ends().await;
        self.r.check(
            end == "done",
            &format!("a text is typed all the same: {end}"),
        );
        self.caps(false);
        self.hears("the computer says that it is off", |v| {
            v["locks"]["caps"] == false
        })
        .await;
    }

    async fn a_role_dies_with_a_key_down(&mut self) {
        self.key(5).await;
        self.sees("a key goes down", &[(KEY, 48, 1)]).await;
        let before = self.last["role"].clone();
        shell(&format!("kill -9 {}", role("input").unwrap()));
        // It also puts the pointer into the middle, because it cannot know where it was.
        let got = self.events(3, PATIENCE).await;
        let ok = got.contains(&(KEY, 48, 0));
        self.r
            .check(ok, &format!("the next input role lets go of it: {got:?}"));
        self.hears("keyboard and mouse work again", |v| {
            v["role"] != before && v["ready"] == true && v["usb"] == "ready"
        })
        .await;
    }

    /// Known lines, and every key must arrive. There is no Enter in them.
    async fn all_letters(&mut self) {
        self.events(9, Duration::from_millis(300)).await;
        let start = Instant::now();
        let keys = lines(SPACE);
        let mut wanted = Vec::new();
        for k in keys {
            self.key(k).await;
            self.key(0).await;
            let code = CODES[usize::from(k) - 4];
            wanted.extend([(KEY, code, 1), (KEY, code, 0)]);
        }
        let what = format!("{} letters, complete and in order", wanted.len() / 2);
        self.sees_in(&what, &wanted, Duration::from_secs(120)).await;
        println!("info  it took {} ms", start.elapsed().as_millis());
    }

    /// The computer may look at a new disk by itself, and then it is locked for a moment.
    async fn takes_out(&mut self, what: &str) {
        let mut ok = false;
        for _ in 0..7 {
            self.ask(json!({ "type": "eject" })).await;
            let out =
                |v: &Value| v["drive"]["inserted"].is_null() && v["drive"]["problem"].is_null();
            ok = self.wait_for(Duration::from_secs(3), out).await;
            if ok {
                break;
            }
        }
        self.r.check(ok, what);
    }

    async fn the_cable(&mut self) {
        // The new input role put the pointer into the middle.
        self.events(9, Duration::from_millis(300)).await;
        self.key(6).await;
        self.sees("a key goes down", &[(KEY, 46, 1)]).await;
        // Only for the simulated USB port, which notices this. The port of the Cube does not: only a real cable can show it there.
        let usb = self.computer().usb().expect("our device");
        let switch = usb.join("authorized");
        *RESTORE.lock().unwrap() = Some(switch.clone());
        std::fs::write(&switch, "0").unwrap();
        self.hears("the cable is out", |v| {
            v["usb"] == "unplugged" && v["locks"].is_null()
        })
        .await;
        // The computer has no device that could hear this one, and the server must throw it away.
        self.guarded = false;
        self.key(7).await;
        self.guarded = true;
        // Before the server hears that the cable is in.
        self.events(9, Duration::from_millis(500)).await;
        std::fs::write(&switch, "1").unwrap();
        *RESTORE.lock().unwrap() = None;
        let events = take(&mut self.r, self.computer.as_ref().expect("the numbers")).await;
        self.events = events.expect("the input devices");
        self.hears_now("the cable is in", |v| v["usb"] == "ready")
            .await;
        self.key(0).await;
        self.key(8).await;
        self.key(0).await;
        self.sees("only new keys arrive", &[(KEY, 18, 1), (KEY, 18, 0)])
            .await;
    }

    fn usb_number(&self) -> Option<String> {
        // It gets another number each time that it is connected.
        std::fs::read_to_string(self.computer().usb().ok()?.join("devnum")).ok()
    }

    /// `here`: the server runs on this computer too.
    async fn drive(&mut self, c: &mut Client, here: bool) {
        const SIZE: usize = 3 << 20;
        // Different, so that nothing old passes for the new image.
        let data = |name: &str| -> Vec<u8> {
            let step = if name == "b.img" { 11 } else { 7 };
            let numbers = 0..SIZE as u32 / 4;
            numbers.flat_map(|i| (i * step + 1).to_le_bytes()).collect()
        };
        for (name, size) in [("a.iso", SIZE), ("b.img", SIZE), ("small.iso", 4096)] {
            let about = json!({ "name": name, "size": size, "stamp": 1 });
            c.call("POST", "/api/images", Some(about)).await;
            let (_, a) = c
                .part(
                    &format!("/api/images/{name}"),
                    0,
                    data(name)[..size].to_vec(),
                )
                .await;
            self.r
                .check(a["done"] == true, &format!("{name} is on the device"));
        }
        // From one kind to the other and back, always over the same connection.
        let number = self.usb_number();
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
            let (mut read, data) = (vec![0; SIZE], data(name));
            let same = becomes(|| {
                let f = self.computer().open_drive(cd, false);
                f.is_ok_and(|f| f.read_exact_at(&mut read, 0).is_ok()) && read == data
            })
            .await;
            self.r.check(same, "the computer reads the same bytes");
            if !cd {
                let d = self.computer().drive(false).unwrap_or_default();
                let ro = std::fs::read_to_string(format!("/sys/block/{d}/ro"));
                self.r
                    .check(ro.is_ok_and(|r| r.trim() == "1"), "it cannot write");
            }
            let open = self.computer().open_drive(cd, false);
            self.r.check(open.is_ok(), "the computer uses the drive");
            self.ask(json!({ "type": "eject" })).await;
            self.hears("the drive is locked and keeps the image", |v| {
                v["drive"]["problem"] == "locked" && v["drive"]["inserted"] == name
            })
            .await;
            // Only where the device is its own computer: a program that reads the disk now gets errors.
            if here && self.last["drive"]["canForce"] == true {
                self.ask(json!({ "type": "eject", "force": true })).await;
                self.hears("with force it is out of the locked drive", |v| {
                    v["drive"]["inserted"].is_null() && v["drive"]["problem"].is_null()
                })
                .await;
                drop(open);
                continue;
            }
            drop(open);
            if cd {
                // Others on this computer may look at the CD for a moment.
                let mut done = Ok(());
                becomes(|| {
                    done = self.computer().eject();
                    done.is_ok()
                })
                .await;
                self.r
                    .check(done.is_ok(), &format!("the eject button: {done:?}"));
                self.hears("the computer ejects the CD", |v| {
                    v["drive"]["inserted"].is_null()
                })
                .await;
                continue;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
            self.takes_out("we eject the disk").await;
        }
        let same = self.usb_number() == number && number.is_some();
        self.r.check(same, "all that over one connection");
        self.ask(json!({ "type": "insert", "name": "small.iso", "cd": true }))
            .await;
        self.hears("too small for a CD", |v| v["drive"]["problem"] == "cdSize")
            .await;
        // The kernel opens an image with the rights of the drive role, and they are not enough here.
        use std::os::unix::fs::PermissionsExt;
        let file = Path::new("state/web/images/a.iso");
        if here && file.exists() {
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

    /// The computer sees the other speed, and everything works again. The image stays in the drive.
    async fn speed(&mut self, c: &mut Client) {
        let (_, now) = c.call("GET", "/api/usb-speed", None).await;
        // This kernel cannot begin slow and change to fast.
        let known = json!({ "possible": true, "automatic": false, "speed": "fast", "mbit": 480 });
        self.r.check(now == known, &format!("the speed: {now}"));
        for (name, mbit) in [("compatible", 12), ("fast", 480)] {
            // Any key here would reach another program: nobody has taken the new device yet.
            self.guarded = false;
            let (before, role) = (self.usb_number(), self.last["role"].clone());
            let b = json!({ "speed": name });
            let (status, _) = c.call("POST", "/api/usb-speed", Some(b)).await;
            self.r.check(status == 200, &format!("{name}: {status}"));
            let events = take(&mut self.r, self.computer.as_ref().expect("the numbers")).await;
            let Some(events) = events else { return };
            self.events = events;
            let usb = self.computer().usb().expect("our device");
            let is = std::fs::read_to_string(usb.join("speed")).unwrap_or_default();
            self.r.check(
                is.trim() == mbit.to_string() && self.usb_number() != before,
                &format!("the computer sees it again, with {} Mbit/s", is.trim()),
            );
            self.guarded = true;
            self.wait_for(PATIENCE, |v| {
                v["role"] != role && v["ready"] == true && v["usb"] == "ready"
            })
            .await;
            // The new input role puts the pointer into the middle.
            self.events(9, Duration::from_millis(500)).await;
            self.key(9).await;
            self.key(0).await;
            self.sees("a key arrives", &[(KEY, 33, 1), (KEY, 33, 0)])
                .await;
            self.hears_now("the image is still in the drive", |v| {
                v["drive"]["inserted"] == "b.img"
            })
            .await;
            tokio::time::sleep(Duration::from_secs(2)).await;
            let (_, now) = c.call("GET", "/api/usb-speed", None).await;
            self.r.check(
                now["speed"] == name && now["mbit"] == mbit,
                &format!("the server says it: {now}"),
            );
        }
        self.guarded = false;
    }

    async fn light(&mut self) {
        // As if the computer goes off and then sleeps: 1 is off.
        let light = self.lines.join("gpio24/value");
        // A light that was never on could be missing.
        std::fs::write(&light, "0").unwrap();
        tokio::time::sleep(Duration::from_secs(5)).await;
        std::fs::write(&light, "1").unwrap();
        // While the computer uses our keyboard, it cannot be off.
        let is = |v: &Value, light: &str| {
            let says = if v["usb"] == "ready" {
                "unknown"
            } else {
                light
            };
            v["power"]["computer"] == says
        };
        self.hears("the light is off", |v| is(v, "off")).await;
        let blinking = format!(
            "for i in 1 2 3 4 5 6 7 8; do echo $((i % 2)) >{}; sleep 1; done",
            light.display()
        );
        let mut blinks = Command::new("/bin/sh")
            .args(["-c", &blinking])
            .spawn()
            .unwrap();
        self.hears("the light blinks", |v| is(v, "blinking")).await;
        blinks.wait().unwrap();
        self.hears("the computer is on", |v| v["power"]["computer"] == "on")
            .await;
    }

    /// `<computer>:<buttons>`, for example `unknown:power,reset` or `on:`. A button that is not there cannot be pressed.
    async fn state(&mut self, wanted: &str) {
        let (computer, buttons) = wanted.split_once(':').expect("computer:buttons");
        let has = |b: &str| buttons.split(',').any(|x| x == b);
        let (power, reset) = (has("power"), has("reset"));
        self.hears_now(&format!("the page knows {wanted}"), |v| {
            let p = &v["power"];
            p["computer"] == computer && p["button"] == power && p["reset"] == reset
        })
        .await;
        for (there, press) in [(power, "short"), (reset, "reset")] {
            if there {
                continue;
            }
            self.ask(json!({ "type": "press", "press": press })).await;
            let pressed = self
                .wait_for(Duration::from_secs(1), |v| {
                    !v["power"]["pressing"].is_null()
                })
                .await;
            self.r
                .check(!pressed, &format!("no {press} press without that button"));
        }
    }

    /// The button must come up again whatever happens to our processes.
    async fn power(&mut self) {
        self.ask(json!({ "type": "press", "press": "short" })).await;
        self.line("the power button goes down", POWER, 1, 0, 1000)
            .await;
        self.line("and up", POWER, 0, 100, 1500).await;
        tokio::time::sleep(Duration::from_secs(3)).await;
        for (how, most) in [("-9", 300), ("-STOP", 9000)] {
            self.ask(json!({ "type": "press", "press": "long" })).await;
            self.line("a long press begins", POWER, 1, 0, 5000).await;
            let process = role("input").unwrap();
            // Messages from before this may still wait, and what is sent to the new one counts only after it was heard of.
            let before = self.last["role"].clone();
            shell(&format!("kill {how} {process}"));
            let what = format!("the button comes up when the input role gets {how}");
            self.line(&what, POWER, 0, 0, most).await;
            self.hears("there is a new input role", |v| {
                v["role"] != before && v["ready"] == true && v["power"].is_object()
            })
            .await;
            let new = becomes(|| role("input").is_some_and(|p| p != process)).await;
            self.r.check(new, "it is another process");
        }
    }

    /// Last, because the server is gone after this.
    async fn the_start_process_dies(&mut self) {
        self.ask(json!({ "type": "press", "press": "long" })).await;
        self.line("a long press begins", POWER, 1, 0, 5000).await;
        shell("kill -9 $(cat server.pid)");
        self.line(
            "the button comes up when the starting process dies",
            POWER,
            0,
            0,
            500,
        )
        .await;
        let gone = becomes(|| ["web", "input", "drive"].iter().all(|r| role(r).is_none())).await;
        self.r.check(gone, "all roles are gone");
    }
}

/// The codes in linux/input-event-codes.h of the usages 4 to 44 of a keyboard: letters, digits, Enter to Space.
const CODES: [u16; 41] = [
    30, 48, 46, 32, 18, 33, 34, 35, 23, 36, 37, 38, 50, 49, 24, 25, 16, 19, 31, 20, 22, 47, 17, 45,
    21, 44, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 28, 1, 14, 15, 57,
];
const ENTER: u8 = 40;
const SPACE: u8 = 44;

/// 2000 letters in 40 lines, each with its number, so that a missing letter is easy to find.
fn lines(end: u8) -> Vec<u8> {
    let mut keys = Vec::new();
    for line in 0..40u8 {
        // 1 to 9 are the codes 30 to 38, and 0 is 39.
        let digit = |d: u8| if d == 0 { 39 } else { 29 + d };
        keys.extend([digit(line / 10), digit(line % 10)]);
        keys.extend((0..47).map(|i| 4 + (i + line) % 26));
        keys.push(end);
    }
    keys
}

async fn letters(h: &mut Hands) {
    for k in lines(ENTER) {
        h.key(k).await;
        h.key(0).await;
    }
}

/// Shows what `attached` would use. It opens nothing.
pub fn look(id: &str) -> u32 {
    let mut r = Report {
        failed: 0,
        expected: 0.0,
    };
    let Some(c) = Computer::new(id) else {
        r.check(false, "the numbers must look like 1234:abcd");
        return r.failed;
    };
    let usb = c.usb();
    r.check(usb.is_ok(), &format!("the USB device: {usb:?}"));
    let inputs = c.inputs();
    r.check(
        inputs.len() == INPUTS,
        &format!("input devices: {inputs:?}"),
    );
    let drives = [c.drive(true), c.drive(false)];
    let both = drives.iter().all(Option::is_some);
    r.check(both, &format!("drives: {drives:?}"));
    r.failed
}

/// The tests on a computer that may be in use for something else: it starts no program, writes no file, and opens only what belongs to the
/// USB device with these numbers.
pub async fn attached(address: SocketAddr, id: &str, parts: &str) -> u32 {
    let mut r = Report {
        failed: 0,
        expected: 0.0,
    };
    let parts: Vec<&str> = parts.split(',').collect();
    let known = ["keys", "drive", "letters"];
    let computer = Computer::new(id).filter(|_| parts.iter().all(|p| known.contains(p)));
    let Some(computer) = computer else {
        r.check(
            false,
            "the numbers must look like 1234:abcd, and the parts are keys, drive and letters",
        );
        return r.failed;
    };
    // Before the server hears of us at all.
    let Some(events) = take(&mut r, &computer).await else {
        return r.failed;
    };
    let Some(mut c) = enter(address, &password()).await else {
        r.check(false, "no login");
        return r.failed;
    };
    let mut h = Hands {
        r,
        page: c.page().await,
        events,
        lines: PathBuf::new(),
        computer: Some(computer),
        guarded: true,
        last: Value::Null,
    };
    h.hears("the page has control, and USB and drive are there", |v| {
        v["mine"] == true && v["ready"] == true && v["usb"] == "ready" && v["drive"].is_object()
    })
    .await;
    for p in parts {
        println!("info  {p}");
        match p {
            "keys" => h.keyboard_and_mice().await,
            "letters" => h.all_letters().await,
            _ => {
                h.drive(&mut c, false).await;
                h.takes_out("the drive is empty at the end").await;
            }
        }
    }
    let failed = h.r.failed;
    // The server throws away what waits when the page is gone.
    drop(h);
    failed
}

/// On the device itself, where commands of the shell may be used. `part` is what to do: `all` in tools/test-hands.sh, where the device is
/// its own computer, and the others in tools/card-hands.sh.
pub async fn run(address: SocketAddr, lines: &Path, part: &str, id: Option<&str>) -> u32 {
    let mut r = Report {
        failed: 0,
        expected: 0.0,
    };
    let Some(mut c) = enter(address, &password()).await else {
        r.check(false, "no login");
        return r.failed;
    };
    let mut events = mpsc::channel().1;
    let all = part == "all";
    let computer = id.and_then(Computer::new);
    if all {
        let computer = computer.as_ref().expect("the numbers");
        let Some(e) = take(&mut r, computer).await else {
            return r.failed;
        };
        events = e;
    }
    let page = c.page().await;
    let mut h = Hands {
        r,
        page,
        events,
        lines: lines.into(),
        computer,
        guarded: false,
        last: Value::Null,
    };
    h.hears("the page has control", |v| {
        v["mine"] == true && v["ready"] == true
    })
    .await;
    if all {
        h.hears_now("USB and drive are there", |v| {
            v["usb"] == "ready" && v["drive"].is_object()
        })
        .await;
        h.keyboard_and_mice().await;
        h.caps_lock().await;
        h.a_role_dies_with_a_key_down().await;
        h.a_computer_that_does_not_say_it().await;
        h.the_cable().await;
        h.guarded = false;
        h.light().await;
        h.drive(&mut c, true).await;
        h.speed(&mut c).await;
    }
    if part == "letters" {
        letters(&mut h).await;
        println!(
            "info  look at the computer: 40 lines of 49 characters, the first two are the number of the line"
        );
        tokio::time::sleep(Duration::from_secs(45)).await;
    }
    if part == "light" {
        h.light().await;
    }
    if let Some(wanted) = part.strip_prefix("state:") {
        h.state(wanted).await;
    }
    // It must see the press: a program that ends at once can take its message with it.
    if let Some(down) = ["hold:low", "hold"].iter().position(|p| *p == part) {
        h.ask(json!({ "type": "press", "press": "long" })).await;
        h.line("a long press begins", POWER, down as _, 0, 5000)
            .await;
    }
    if all || part == "buttons" {
        h.power().await;
        h.the_start_process_dies().await;
    }
    h.r.failed
}
