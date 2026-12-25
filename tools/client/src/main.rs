//! `gluur-watch`: watches a Gluur server from another computer and writes what arrives, one line per check.

use std::net::SocketAddr;
use std::process::ExitCode;
use std::time::Duration;

use futures_util::future::join_all;
use gluur_client::{Client, Pictures, direct, text, watch};

const HELP: &str = "\
Usage: gluur-watch <address:port> <setup code> <pictures/s expected> [seconds]

Sets up a new server and watches: one viewer over WebRTC, one without WebRTC, and three at once.
";

struct Report {
    failed: u32,
    expected: f64,
}

impl Report {
    fn check(&mut self, ok: bool, text: &str) {
        println!("{} {text}", if ok { "ok   " } else { "FAIL " });
        self.failed += u32::from(!ok);
    }

    /// `least` is the part of the expected rate that must arrive.
    fn pictures(&mut self, who: &str, p: &Pictures, least: f64) {
        let first = p.at.first().map_or(0, Duration::as_millis);
        self.check(
            p.first == [7, 8, 5],
            &format!("{who}: first picture after {first} ms, parts {:?}", p.first),
        );
        let rate = p.rate();
        let text = format!("{who}: {rate:.1} pictures/s, {} expected", self.expected);
        self.check(rate >= self.expected * least, &text);
        let gaps = p.gaps();
        let ms = |i: usize| gaps.get(i).map_or(0.0, |d| d.as_secs_f64() * 1000.0);
        let end = gaps.len().saturating_sub(1);
        let late = gaps
            .iter()
            .filter(|g| g.as_secs_f64() > 2.5 / self.expected)
            .count();
        println!(
            "info  {who}: gap middle {:.1} ms, 99% {:.1} ms, longest {:.1} ms, {late} longer than 2.5 pictures",
            ms(end / 2),
            ms(end * 99 / 100),
            ms(end)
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

async fn run(address: SocketAddr, code: &str, expected: f64, time: Duration) -> u32 {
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
    let mut password = String::from("pw");
    // Nobody needs it again. The keys of a hash map are random.
    use std::hash::{BuildHasher, RandomState};
    password += &format!(
        "{:016x}{:016x}",
        RandomState::new().hash_one(1),
        RandomState::new().hash_one(2)
    );
    let (status, _) = c.setup(code, &password).await;
    r.check(
        status.is_success(),
        &format!("setup with the code: {status}"),
    );
    if !status.is_success() {
        return r.failed;
    }

    let mut page = c.page().await;
    let signal = text(&mut page, "signal").await;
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

    let all = join_all((0..3).map(|_| async {
        let mut page = c.page().await;
        watch(&mut page, usize::MAX, time).await
    }));
    for (i, p) in all.await.iter().enumerate() {
        // Three may be more than the board can do at a high rate. That is to be seen, not an error.
        r.pictures(&format!("viewer {} of 3", i + 1), p, 0.5);
    }
    r.failed
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let parsed = (|| {
        let seconds = args.get(3).map_or(Some(10), |s| s.parse().ok())?;
        Some((
            args.first()?.parse().ok()?,
            args.get(1)?,
            args.get(2)?.parse().ok()?,
            Duration::from_secs(seconds),
        ))
    })();
    let Some((address, code, expected, time)) = parsed else {
        eprint!("{HELP}");
        return ExitCode::from(2);
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    // The release build ends at a panic, so say what that means first.
    std::panic::set_hook(Box::new(|p| {
        println!("FAIL  the test stopped: {p}\nresult: FAIL")
    }));
    let limit = 4 * time + Duration::from_secs(60);
    let failed = runtime
        .block_on(async { tokio::time::timeout(limit, run(address, code, expected, time)).await });
    let failed = failed.expect("it takes too long");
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
