//! `gluur-peep`: watches a Gluur server from another computer and writes what arrives, one line per check.

mod act;
mod agent;
mod api;
mod attached;
mod atx;
mod choices;
#[allow(unsafe_code)]
mod glass;
mod hands;
mod keys;
mod moving;
mod old_kernel;
mod poor;
mod sizes;
mod slow;
mod systems;
mod update;
mod writes;

use std::net::SocketAddr;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use futures_util::SinkExt;
use futures_util::future::join_all;
use gluur_client::{Client, Page, Pictures, direct, text, watch};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;

const HELP: &str = "\
Usage: gluur-peep <address:port> <pictures/s expected> [seconds]
       gluur-peep <address:port> <pictures/s expected> <seconds> load <runs> [viewers]
       gluur-peep <address:port> drive [MB]
       gluur-peep <address:port> hands <chip> all|attached|letters|buttons|light|hold|hold:low|state:<computer>:<buttons>
       gluur-peep <address:port> update <file>
       gluur-peep <address:port> visit <version expected>
       gluur-peep <address:port> attached <vendor:product> [keys,drive,letters]
       gluur-peep <address:port> viewers <how many> [busy [connections at once]]
       gluur-peep <address:port> choices [seconds for each [changes in a row]]
       gluur-peep <address:port> moving <name> [seconds for each]
       gluur-peep <address:port> poor [seconds for each]
       gluur-peep <address:port> sizes <size,size,...> [folder]
       gluur-peep <address:port> api <GET or POST> <path> [JSON]
       gluur-peep <address:port> act <step> [step...]
       gluur-peep <address:port> fetch <system or server> <version>
       gluur-peep <address:port> keys <lines> <ms between two confirmations of a key>
       gluur-peep <address:port> keys-look <seconds>
       gluur-peep <address:port> slow <kbit/s> [seconds]
       gluur-peep <address:port> screenshots <name> [watch]
       gluur-peep card make <folder> <version> <gluur program>
       gluur-peep card start <folder>
       gluur-peep card parts <version> <gluur program> <new kernel> <new system>
       gluur-peep look <vendor:product>
       gluur-peep writes <seconds> [wake]
       gluur-peep atx <folder>
       gluur-peep glass <bus> <address> <folder>
       gluur-peep old-kernel <program> [arguments]

Sets up a new server and watches: one viewer over WebRTC, one without WebRTC, and three at once.

With `load` the server is started <runs> times with different settings. Each time one viewer watches and then three, or
only as many as [viewers] says, and nothing is wrong as long as pictures arrive.

With `drive` it uploads an image of 32 MB, or of another size, while somebody watches, puts it into the virtual drive, ejects and deletes it.

With `hands` it checks what arrives at the USB port and at the buttons, in <chip>, the folder of a GPIO chip with the
lines 23, 24 and 25. `all` is for tools/test-hands.sh, and the others are steps of tools/card-hands.sh and tools/test-gpio.sh.

With `update` it installs an update, and with `visit` it opens the page afterwards. Like `api`, `screenshots` and `sizes` these keep the random
password of the setup in the file gluur-peep.password, and log in with it when the server has a user.

With `card` it makes a simulated card with two systems for `gluur run --board sim --systems`, does what the boot loader does, or makes the two
files for an update of the system. After `start` the program of the system that runs is <folder>/program.

With `viewers` so many people look one after another, each until the first picture. With `busy` new connections keep the web role at work,
4 at once if no number is given.

With `keys` it types <lines> lines through the page, and `keys-look` watches for a while meanwhile. What arrived has to be read on the attached computer.
A confirmation every 1000 ms or more is that of the pages up to 0.1.0-rc.6.

With `slow` the picture and the keys share one connection that carries only so much, as where WebRTC is blocked. It presses Caps Lock again and again.

With `choices` it changes the quality of the video from each choice to each other one, while one viewer watches and then three. Then it
makes many changes in a row.

With `moving` it watches a moving picture for 30 s with each choice, and writes a sample of each into this folder. <name> says what moves.

With `poor` it measures what the pictures need. Then it watches as if through a network that takes two thirds of it, and through one that takes
a third more but loses packets, with much and with little room for packets that wait. It makes these networks itself, without rights on this computer.

With `sizes` it waits until the computer uses each of these sizes, like 1920x1080,1280x720, in this order. It checks that pictures of that size
arrive, stores one as size-1280x720.pgm for a look at whether it is straight, and stops at the first size that does not work.

With `attached` it runs as root on the computer that the server controls, and checks what arrives there. It uses only what belongs to the
one USB device with these numbers, and types only when no other program can hear it. `look` shows what that is, and opens nothing.

With `api` it makes one request and prints the answer. An empty password in the JSON becomes the one of the setup.

With `act` it does what the page does, step by step: JSON, input as hexadecimal digits, or `wait:<ms>`.

With `screenshots` it makes a token and takes pictures as an AI agent does, writes them as <name>-0.jpg and so on into this folder, and puts
the settings back. It sends no input to the computer. With `watch` one viewer watches over WebRTC for 10 s, and then for 20 s while 8 pictures
of the whole screen are taken one after another, and it says how the video was both times.

With `writes` it uses no server and writes to the USB device on this board.

With `atx` it is the ATX board of a JetKVM at the end of the serial line <folder>/line, for tools/test-gpio.sh, with files for `hands` in
that folder. With the file `gone` there it does not answer.

With `old-kernel` the program runs without the calls that the kernel of the NanoKVM does not have, for tests as root.
With `glass` it is a display and its button, for tools/test-screen.sh: /dev/<bus>, with an SSD1306 at this address, and an input device. What it
shows is in <folder>/shown. With the file `gone` there it does not answer, and with `hangs` it answers never.
";

/// The time in milliseconds that this part of all, in percent, does not exceed.
fn part(sorted: &[Duration], percent: usize) -> f64 {
    let i = sorted.len().saturating_sub(1) * percent / 100;
    sorted.get(i).map_or(0.0, |d| d.as_secs_f64() * 1000.0)
}

struct Report {
    failed: u32,
    expected: f64,
}

impl Report {
    fn check(&mut self, ok: bool, text: &str) {
        println!("{} {text}", if ok { "ok   " } else { "FAIL " });
        self.failed += u32::from(!ok);
    }

    /// Says only something when the pictures ended early.
    fn until_the_end(&mut self, who: &str, p: &Pictures) {
        if let Some(why) = p.problem() {
            self.check(false, &format!("{who}: {why}"));
        }
    }

    /// `least` is the part of the expected rate that must arrive.
    fn pictures(&mut self, who: &str, p: &Pictures, least: f64) {
        let first = p.at.first().map_or(0, Duration::as_millis);
        self.check(
            p.first.starts_with(&[7, 8]) && p.first.contains(&5),
            &format!("{who}: first picture after {first} ms, parts {:?}", p.first),
        );
        self.until_the_end(who, p);
        let rate = p.rate();
        let text = format!("{who}: {rate:.1} pictures/s, {} expected", self.expected);
        self.check(rate >= self.expected * least, &text);
        // All of them, so that a pause counts too.
        let time = p
            .watched
            .saturating_sub(p.at.first().copied().unwrap_or_default());
        let wanted = self.expected * least * time.as_secs_f64();
        let text = format!(
            "{who}: {} pictures in {:.1} s, at least {wanted:.0} expected",
            p.at.len(),
            p.watched.as_secs_f64()
        );
        self.check(
            p.at.len() as f64 >= wanted.floor() && !p.at.is_empty(),
            &text,
        );
        let gaps = p.gaps();
        let late = gaps
            .iter()
            .filter(|g| g.as_secs_f64() > 2.5 / self.expected)
            .count();
        println!(
            "info  {who}: gap middle {:.1} ms, 99% {:.1} ms, longest {:.1} ms, {late} longer than 2.5 pictures",
            part(&gaps, 50),
            part(&gaps, 99),
            part(&gaps, 100)
        );
        let delays = p.delays();
        println!(
            "info  {who}: extra delay middle {:.1} ms, 99% {:.1} ms, longest {:.1} ms",
            part(&delays, 50),
            part(&delays, 99),
            part(&delays, 100)
        );
        let bytes: usize = p.sizes.iter().sum();
        let time =
            p.at.last()
                .zip(p.at.first())
                .map_or(1.0, |(b, a)| (*b - *a).as_secs_f64().max(0.001));
        println!(
            "info  {who}: {} pictures, {} complete, {:.0} kbit/s, largest {} bytes",
            p.at.len(),
            p.complete,
            bytes as f64 / 125.0 / time,
            p.sizes.iter().max().unwrap_or(&0)
        );
        if p.packets > 0 {
            println!(
                "info  {who}: {} packets, {} lost at first, {} breaks in the video",
                p.packets, p.lost, p.breaks
            );
        }
        self.check(p.breaks == 0, &format!("{who}: no break in the video"));
    }
}

/// Sets up the server, or logs in when an earlier run did that.
async fn enter(address: SocketAddr, password: &str) -> Option<Client> {
    let mut c = Client {
        address,
        cookie: None,
    };
    let (mut status, _) = c.setup(password).await;
    if !status.is_success() {
        (status, _) = c.login(password).await;
    }
    status.is_success().then_some(c)
}

/// Whether the server is there, or not there, before the time is over.
async fn becomes(address: SocketAddr, there: bool, limit: Duration) -> bool {
    let end = Instant::now() + limit;
    while Instant::now() < end {
        let c = tokio::time::timeout(Duration::from_secs(1), TcpStream::connect(address)).await;
        if matches!(c, Ok(Ok(_))) == there {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    false
}

async fn viewers(c: &Client, count: usize, time: Duration) -> Vec<Pictures> {
    join_all((0..count).map(|_| async {
        let mut page = c.page().await;
        watch(&mut page, usize::MAX, time).await
    }))
    .await
}

async fn load(
    address: SocketAddr,
    expected: f64,
    time: Duration,
    runs: usize,
    counts: &[usize],
) -> u32 {
    let mut r = Report {
        failed: 0,
        expected,
    };
    let password = password();
    for run in 1..=runs {
        if !becomes(address, true, Duration::from_secs(60)).await {
            r.check(false, &format!("run {run}: the server did not start"));
            break;
        }
        // The first connections of a server take longer; that is not what is measured here.
        tokio::time::sleep(Duration::from_secs(1)).await;
        let Some(c) = enter(address, &password).await else {
            r.check(false, &format!("run {run}: no login"));
            break;
        };
        for &count in counts {
            for p in viewers(&c, count, time).await {
                let seconds = time.as_secs_f64();
                let bytes: usize = p.sizes.iter().sum();
                let (gaps, delays) = (p.gaps(), p.delays());
                let text = format!(
                    "run {run}, {count} at once: {:.1} pictures/s, {:.0} kbit/s, {:.0} packets/s, {} lost, {} breaks, gap 99% {:.0} ms, longest {:.0} ms, extra delay middle {:.0} ms, 99% {:.0} ms, longest {:.0} ms",
                    p.rate(),
                    bytes as f64 / 125.0 / seconds,
                    p.packets as f64 / seconds,
                    p.lost,
                    p.breaks,
                    part(&gaps, 99),
                    part(&gaps, 100),
                    part(&delays, 50),
                    part(&delays, 99),
                    part(&delays, 100)
                );
                r.check(p.at.len() > 1, &text);
                r.until_the_end(&format!("run {run}, {count} at once"), &p);
            }
            // So that the board can tell the two apart.
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
        if !becomes(address, false, Duration::from_secs(120)).await {
            r.check(false, &format!("run {run}: the server did not end"));
            break;
        }
    }
    r.failed
}

/// Nobody needs it again. The keys of a hash map are random.
fn password() -> String {
    use std::hash::{BuildHasher, RandomState};
    let part = || RandomState::new().hash_one(1);
    format!("pw{:016x}{:016x}", part(), part())
}

async fn run(address: SocketAddr, expected: f64, time: Duration) -> u32 {
    let mut r = Report {
        failed: 0,
        expected,
    };
    println!(
        "info  {address}, {expected} pictures/s expected, {} s for each test",
        time.as_secs()
    );
    let mut c = Client {
        address,
        cookie: None,
    };
    let password = password();
    let (status, _) = c.setup(&password).await;
    r.check(status.is_success(), &format!("setup: {status}"));
    if !status.is_success() {
        return r.failed;
    }

    let mut page = c.page().await;
    let begin = Instant::now();
    let mut signal = text(&mut page, "signal").await;
    // Just after its start the server has not measured it yet.
    while signal["known"] == false && signal["stuck"] != true && begin.elapsed().as_secs() < 15 {
        signal = text(&mut page, "signal").await;
    }
    r.check(
        signal["width"].as_u64() > Some(0),
        &format!("signal {signal}"),
    );
    let p = watch(&mut page, usize::MAX, time).await;
    r.pictures("webrtc", &p, 0.9);
    drop(page);

    let mut page = c.page().await;
    let p = direct(&mut page, usize::MAX, time).await;
    r.pictures("direct", &p, 0.9);
    drop(page);

    let all = viewers(&c, 3, time).await;
    for (i, p) in all.iter().enumerate() {
        // Three may be more than the board can do at a high rate. That is to be seen, not an error.
        r.pictures(&format!("viewer {} of 3", i + 1), p, 0.5);
    }
    r.failed
}

/// New connections, one after another, so that the web role has work. Returns how many.
async fn work(c: &Client, end: &tokio::sync::Notify) -> u32 {
    let mut count = 0;
    let all = async {
        loop {
            match tokio::time::timeout(Duration::from_secs(5), c.try_connect()).await {
                Ok(Ok(_)) => count += 1,
                _ => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
    };
    tokio::select! {
        () = all => {}
        () = end.notified() => {}
    }
    count
}

/// One viewer after another, each until its first picture, so that the encoder starts so many times: s9-encoder-start.md, 4.
async fn one_by_one(address: SocketAddr, count: usize, busy: usize) -> u32 {
    let mut r = Report {
        failed: 0,
        expected: 30.0,
    };
    let Some(c) = enter(address, &password()).await else {
        r.check(false, "no login");
        return r.failed;
    };
    let end = tokio::sync::Notify::new();
    let test = async {
        let mut times = Vec::new();
        for i in 1..=count {
            let mut page = c.page().await;
            let p = watch(&mut page, 1, Duration::from_secs(10)).await;
            let Some(t) = p.at.first() else {
                let s = tokio::time::timeout(Duration::from_secs(1), text(&mut page, "signal"));
                let s = s.await.unwrap_or(Value::Null);
                r.check(false, &format!("viewer {i}: no picture in 10 s; it says {s}. Look at the server before any other test"));
                break;
            };
            times.push(*t);
            drop(page);
            // The encoder stops when nobody watches.
            tokio::time::sleep(Duration::from_millis(700)).await;
        }
        times.sort();
        let text = format!(
            "{} of {count} viewers got a picture; the first came after {:.0} ms in the middle, {:.0} ms at most",
            times.len(),
            part(&times, 50),
            part(&times, 100)
        );
        r.check(times.len() == count, &text);
        if r.failed == 0 {
            let mut page = c.page().await;
            let p = watch(&mut page, usize::MAX, Duration::from_secs(20)).await;
            let text = format!(
                "then 20 s: {:.1} pictures/s, longest gap {:.0} ms",
                p.rate(),
                part(&p.gaps(), 100)
            );
            r.check(p.at.len() > 1, &text);
            r.until_the_end("then 20 s", &p);
        }
        end.notify_waiters();
    };
    let (made, ()) = tokio::join!(join_all((0..busy).map(|_| work(&c, &end))), test);
    if busy > 0 {
        let made: u32 = made.iter().sum();
        println!("info  meanwhile {made} new connections, {busy} at once");
    }
    r.failed
}

/// Asks something of the drive and waits until the server says what is in it.
async fn drive_shows(page: &mut Page, m: Value, inside: Value) -> bool {
    page.send(Message::text(m.to_string())).await.unwrap();
    for _ in 0..20 {
        let d = &text(page, "control").await["drive"];
        if d["inserted"] == inside && d["problem"].is_null() {
            return true;
        }
    }
    false
}

async fn drive(address: SocketAddr, megabytes: usize) -> u32 {
    let size = megabytes.clamp(4, 2000) / 4 * PART;
    const PART: usize = 4 << 20;
    let mut r = Report {
        failed: 0,
        expected: 0.0,
    };
    let Some(mut c) = enter(address, &password()).await else {
        r.check(false, "no login");
        return r.failed;
    };
    let mut page = c.page().await;
    let (viewer, time) = (c.clone(), Duration::from_secs(5));
    let before = viewers(&viewer, 1, time).await[0].rate();
    let watching = tokio::spawn(async move { viewers(&viewer, 1, time).await[0].rate() });

    let name = "gluur-test.img";
    let path = format!("/api/images/{name}");
    let about = json!({ "name": name, "size": size, "stamp": 1 });
    let (status, a) = c.call("POST", "/api/images", Some(about)).await;
    r.check(status.is_success(), &format!("the upload begins: {a}"));
    let start = Instant::now();
    let mut done = false;
    for at in (0..size).step_by(PART) {
        let (_, a) = c.part(&path, at, vec![(at / PART) as u8; PART]).await;
        done = a["done"] == true;
    }
    let speed = size as f64 / 1e6 / start.elapsed().as_secs_f64();
    r.check(done, &format!("the upload is complete, {speed:.1} MB/s"));
    let during = watching.await.unwrap();
    println!(
        "info  {before:.1} pictures/s before the upload, {during:.1} in the 5 s from its start"
    );

    let insert = json!({ "type": "insert", "name": name, "cd": false });
    let ok = drive_shows(&mut page, insert, json!(name)).await;
    r.check(ok, "the image is in the drive");
    let (status, _) = c.call("DELETE", &path, None).await;
    r.check(!status.is_success(), "it cannot be deleted there");
    let ok = drive_shows(&mut page, json!({ "type": "eject" }), Value::Null).await;
    r.check(ok, "the drive is empty again");
    let (status, _) = c.call("DELETE", &path, None).await;
    r.check(status.is_success(), "the image is deleted");
    r.failed
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "writes") {
        let time = Duration::from_secs(args.get(1).and_then(|s| s.parse().ok()).unwrap_or(60));
        let wake = args.get(2).is_some_and(|a| a == "wake");
        return match writes::run(time, wake) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                println!("FAIL  {e}");
                ExitCode::FAILURE
            }
        };
    }
    let megabytes = args.get(2).map_or(Some(32), |s| s.parse::<usize>().ok());
    let with_drive = matches!(args.len(), 2 | 3) && args[1] == "drive";
    if let [address, what @ ("update" | "visit" | "screenshots"), rest] =
        args.iter().map(String::as_str).collect::<Vec<_>>()[..]
        && let Ok(address) = address.parse()
    {
        return end(runtime().block_on(async {
            match what {
                "update" => update::update(address, rest).await,
                "screenshots" => agent::screenshots(address, rest, false).await,
                _ => update::visit(address, rest).await,
            }
        }));
    }
    if let [address, "screenshots", name, "watch"] =
        args.iter().map(String::as_str).collect::<Vec<_>>()[..]
        && let Ok(address) = address.parse()
    {
        return end(runtime().block_on(agent::screenshots(address, name, true)));
    }
    if let [address, "fetch", kind, version] =
        args.iter().map(String::as_str).collect::<Vec<_>>()[..]
        && let Ok(address) = address.parse()
    {
        return end(runtime().block_on(update::fetch(address, kind, version)));
    }
    if let [address, "api", method, path, body @ ..] =
        &args.iter().map(String::as_str).collect::<Vec<_>>()[..]
        && let Ok(address) = address.parse()
    {
        let body = body.first().copied();
        return end(runtime().block_on(api::call(address, method, path, body)));
    }
    if let [address, "act", steps @ ..] = &args.iter().map(String::as_str).collect::<Vec<_>>()[..]
        && let Ok(address) = address.parse()
    {
        return end(runtime().block_on(act::act(address, steps)));
    }
    if let [address, "viewers", count, rest @ ..] =
        &args.iter().map(String::as_str).collect::<Vec<_>>()[..]
        && let (Ok(address), Ok(count)) = (address.parse(), count.parse())
        && let Some(busy) = match rest {
            [] => Some(0),
            ["busy"] => Some(4),
            ["busy", n] => n.parse().ok(),
            _ => None,
        }
    {
        return end(runtime().block_on(one_by_one(address, count, busy)));
    }
    if let [address, what @ ("moving" | "poor"), rest @ ..] =
        &args.iter().map(String::as_str).collect::<Vec<_>>()[..]
        && let Ok(address) = address.parse()
        && let Some((name, seconds)) = match (*what, rest) {
            ("moving", [name]) => Some((*name, Some(30))),
            ("moving", [name, s]) => Some((*name, s.parse().ok())),
            ("poor", []) => Some(("", Some(20))),
            ("poor", [s]) => Some(("", s.parse().ok())),
            _ => None,
        }
        // It becomes a part of the name of a file.
        && name.chars().all(|c| c.is_ascii_alphanumeric())
        && let Some(seconds @ 3..=600) = seconds
    {
        let time = Duration::from_secs(seconds);
        return end(runtime().block_on(async {
            match *what {
                "moving" => moving::run(address, name, time).await,
                _ => poor::run(address, time).await,
            }
        }));
    }
    if let [address, what, lines, beat] = &args[..]
        && what == "keys"
        && let (Ok(address), Ok(lines @ 1..=100), Ok(beat @ 10..=5000)) =
            (address.parse(), lines.parse(), beat.parse())
    {
        let beat = Duration::from_millis(beat);
        return end(runtime().block_on(keys::run(address, lines, beat)));
    }
    if let [address, what, time] = &args[..]
        && what == "keys-look"
        && let (Ok(address), Ok(time @ 3..=600)) = (address.parse(), time.parse())
    {
        return end(runtime().block_on(keys::look(address, Duration::from_secs(time))));
    }
    if let [address, what, kbits, rest @ ..] = &args[..]
        && what == "slow"
        && let (Ok(address), Ok(kbits @ 100..=1_000_000)) = (address.parse(), kbits.parse())
        && let Some(seconds @ 5..=600) = match rest {
            [] => Some(20),
            [s] => s.parse().ok(),
            _ => None,
        }
    {
        return end(runtime().block_on(slow::run(address, kbits, Duration::from_secs(seconds))));
    }
    if let [name, bus, address, folder] = &args[..]
        && name == "glass"
    {
        let address = address
            .strip_prefix("0x")
            .and_then(|a| u16::from_str_radix(a, 16).ok());
        let Some(address) = address else {
            println!("FAIL  the address must be like 0x3c");
            return ExitCode::FAILURE;
        };
        let Err(e) = glass::run(bus, address, std::path::Path::new(folder));
        println!("FAIL  {e}");
        return ExitCode::FAILURE;
    }
    if let [name, width, height, pipe] = &args[..]
        && name == "touch"
        && let (Ok(width), Ok(height)) = (width.parse(), height.parse())
    {
        let Err(e) = glass::touch(width, height, pipe.as_ref());
        println!("FAIL  {e}");
        return ExitCode::FAILURE;
    }
    if let [name, program, args @ ..] = &args[..]
        && name == "old-kernel"
    {
        println!("FAIL  {program}: {}", old_kernel::run(program, args));
        return ExitCode::FAILURE;
    }
    if let [what, folder] = &args[..]
        && what == "atx"
    {
        return match atx::run(folder.as_ref()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                println!("FAIL  {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.first().is_some_and(|a| a == "card") {
        let rest: Vec<_> = args[1..].iter().map(String::as_str).collect();
        return match systems::run(&rest) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                println!("FAIL  {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.first().is_some_and(|a| a == "look") && args.len() == 2 {
        return end(hands::look(&args[1]));
    }
    if let [address, "attached", id, parts @ ..] =
        &args.iter().map(String::as_str).collect::<Vec<_>>()[..]
        && parts.len() <= 1
        && let Ok(address) = address.parse()
    {
        let parts = parts.first().unwrap_or(&"keys,drive");
        let failed = runtime().block_on(hands::attached(address, id, parts));
        attached::leave();
        return end(failed);
    }
    if matches!(args.len(), 3 | 4) && args[1] == "sizes" {
        let sizes: Result<Vec<gluur_core::sizes::Size>, _> =
            args[2].split(',').map(str::parse).collect();
        let (Ok(address), Ok(sizes)) = (args[0].parse(), sizes) else {
            eprint!("{HELP}");
            return ExitCode::from(2);
        };
        let folder = std::path::Path::new(args.get(3).map_or(".", String::as_str));
        return end(runtime().block_on(sizes::run(address, &sizes, folder)));
    }
    if matches!(args.len(), 2..=4) && args[1] == "choices" {
        let number = |i, normal| {
            args.get(i)
                .map_or(Some(normal), |s: &String| s.parse().ok())
        };
        let (Ok(address), Some(step @ 3..), Some(many)) =
            (args[0].parse(), number(2, 7u32), number(3, 40u32))
        else {
            eprint!("{HELP}");
            return ExitCode::from(2);
        };
        let step = Duration::from_secs(step.into());
        return end(runtime().block_on(choices::run(address, step, many)));
    }
    if matches!(args.len(), 4 | 5) && args[1] == "hands" {
        let Ok(address) = args[0].parse() else {
            eprint!("{HELP}");
            return ExitCode::from(2);
        };
        return end(runtime().block_on(hands::run(
            address,
            args[2].as_ref(),
            &args[3],
            args.get(4).map(String::as_str),
        )));
    }
    let parsed = (|| {
        let seconds = args.get(2).map_or(Some(10), |s| s.parse().ok())?;
        let runs: Option<(usize, Vec<usize>)> = match args.get(3).map(String::as_str) {
            Some("load") => {
                let counts = match args.get(5) {
                    Some(n) => vec![n.parse().ok()?],
                    None => vec![1, 3],
                };
                Some((args.get(4)?.parse().ok()?, counts))
            }
            Some(_) => return None,
            None => None,
        };
        Some((
            args.first()?.parse().ok()?,
            if with_drive {
                0.0
            } else {
                args.get(1)?.parse().ok()?
            },
            Duration::from_secs(seconds),
            runs,
        ))
    })();
    let Some((address, expected, time, runs)) = parsed else {
        eprint!("{HELP}");
        return ExitCode::from(2);
    };
    let one = 4 * time + Duration::from_secs(60);
    let failed = runtime().block_on(async {
        match runs {
            None if with_drive => {
                let megabytes = megabytes.unwrap_or(32);
                let limit = Duration::from_secs(180 + megabytes as u64);
                tokio::time::timeout(limit, drive(address, megabytes)).await
            }
            None => tokio::time::timeout(one, run(address, expected, time)).await,
            Some((n, counts)) => {
                let all = load(address, expected, time, n, &counts);
                tokio::time::timeout(one * n as u32, all).await
            }
        }
    });
    let failed = failed.expect("it takes too long");
    end(failed)
}

fn runtime() -> tokio::runtime::Runtime {
    // The release build ends at a panic, so say what that means first.
    std::panic::set_hook(Box::new(|p| {
        println!("FAIL  the test stopped: {p}\nresult: FAIL");
        attached::leave();
    }));
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn end(failed: u32) -> ExitCode {
    println!(
        "result: {}",
        if failed == 0 {
            "PASS".into()
        } else {
            format!("FAIL ({failed})")
        }
    );
    ExitCode::from(u8::from(failed != 0))
}
