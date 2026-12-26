//! Changes the quality of the video while others watch.

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use futures_util::SinkExt;
use futures_util::future::join_all;
use gluur_client::{Client, Page, Pictures, text, watch};
use serde_json::json;
use tokio_tungstenite::tungstenite::Message;

use crate::{Report, enter, part, password};

/// The names, with pictures per second at most and kbit/s.
pub const SMOOTH: (&str, f64, f64) = ("smooth", 60.0, 6000.0);
pub const SLOW: (&str, f64, f64) = ("slow", 10.0, 500.0);
pub const SHARP: (&str, f64, f64) = ("sharp", 30.0, 3000.0);
/// From each one to each other one. It begins with `sharp`.
const ALL: [(&str, f64, f64); 6] = [SMOOTH, SLOW, SHARP, SLOW, SMOOTH, SHARP];
/// A change is over after this time.
const CHANGE: Duration = Duration::from_secs(2);

pub async fn choose(page: &mut Page, name: &str) {
    let m = json!({ "type": "quality", "quality": name }).to_string();
    page.send(Message::text(m)).await.unwrap();
}

/// Waits until the server knows the signal, and says what it is.
pub async fn ready(page: &mut Page) {
    let mut signal = text(page, "signal").await;
    // Just after its start the server has not measured it yet.
    while signal["known"] == false && signal["stuck"] != true {
        signal = text(page, "signal").await;
    }
    println!("info  signal {signal}");
}

/// Waits until the server says this rate, or half of it: then the computer sends fewer. Returns what it said last.
pub async fn rate(page: &mut Page, wanted: f64) -> f64 {
    loop {
        let next = tokio::time::timeout(CHANGE, text(page, "signal")).await;
        match next.ok().and_then(|s| s["fps"].as_f64()) {
            Some(fps) if fps == wanted => return fps,
            Some(_) => {}
            None => return wanted,
        }
    }
}

/// So many viewers watch until `work` is done, and each result comes with the moment when it began.
async fn watched<T>(
    c: &Client,
    count: usize,
    time: Duration,
    work: impl Future<Output = T>,
) -> (Vec<(Instant, Pictures)>, T) {
    let all = join_all((0..count).map(|_| async {
        let mut page = c.page().await;
        let begin = Instant::now();
        (begin, watch(&mut page, usize::MAX, time).await)
    }));
    tokio::join!(all, work)
}

pub async fn run(address: SocketAddr, code: &str, step: Duration, many: u32) -> u32 {
    let mut r = Report {
        failed: 0,
        expected: 0.0,
    };
    let Some(c) = enter(address, code, &password()).await else {
        r.check(false, "no login");
        return r.failed;
    };
    // The first page has control, and it does not watch.
    let mut desk = c.page().await;
    ready(&mut desk).await;
    let begin = Duration::from_secs(3);
    for count in [1, 3] {
        let time = begin + step * ALL.len() as u32;
        let changes = async {
            tokio::time::sleep(begin).await;
            let mut changes = Vec::new();
            for q in ALL {
                let asked = Instant::now();
                choose(&mut desk, q.0).await;
                let fps = rate(&mut desk, q.1).await;
                changes.push((q, asked, fps));
                tokio::time::sleep_until((asked + step).into()).await;
            }
            changes
        };
        let (viewers, changes) = watched(&c, count, time, changes).await;
        let mut from = SHARP.0;
        for (q, asked, fps) in changes {
            for (i, (began, p)) in viewers.iter().enumerate() {
                let who = format!("{} of {count}, {from} to {}", i + 1, q.0);
                change(&mut r, &who, p, asked - *began, step, (fps, q.2, count));
            }
            from = q.0;
        }
        for (i, (_, p)) in viewers.iter().enumerate() {
            r.until_the_end(&format!("{} of {count}", i + 1), p);
            r.check(
                p.breaks == 0,
                &format!(
                    "{} of {count}: {} breaks in the video, {} of {} packets lost at first",
                    i + 1,
                    p.breaks,
                    p.lost,
                    p.packets
                ),
            );
        }
    }

    // More often than the server does it, and at last all at once.
    let pause = Duration::from_millis(1100);
    let time = pause * many + Duration::from_secs(6);
    let changes = async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        for i in 0..many {
            choose(&mut desk, ALL[i as usize % 3].0).await;
            tokio::time::sleep(pause).await;
        }
        for i in 0..100 {
            choose(&mut desk, ALL[i % 3].0).await;
        }
        choose(&mut desk, SHARP.0).await;
    };
    let (viewers, ()) = watched(&c, 1, time, changes).await;
    let (_, p) = &viewers[0];
    r.until_the_end("many changes", p);
    r.check(
        p.at.len() > 1 && p.breaks == 0 && part(&p.gaps(), 100) < 2000.0,
        &format!(
            "{many} changes, one each {} ms, and then 101 at once: {} pictures, {} complete, longest gap {:.0} ms, {} breaks",
            pause.as_millis(),
            p.at.len(),
            p.complete,
            part(&p.gaps(), 100),
            p.breaks
        ),
    );
    let mut page = c.page().await;
    let p = watch(&mut page, usize::MAX, Duration::from_secs(5)).await;
    r.until_the_end("the last choice", &p);
    let fps = p.rate();
    r.check(
        (10.5..33.0).contains(&fps),
        &format!("then the last choice, sharp: {fps:.1} pictures/s"),
    );
    r.failed
}

/// What one viewer got around a change that was asked for at `asked`.
fn change(
    r: &mut Report,
    who: &str,
    p: &Pictures,
    asked: Duration,
    step: Duration,
    (fps, kbps, viewers): (f64, f64, usize),
) {
    // The gap that begins before the change ends after it, so it counts too.
    let gaps =
        p.at.windows(2)
            .filter(|w| w[1] > asked && w[0] < asked + CHANGE);
    let longest = gaps.map(|w| w[1] - w[0]).max().unwrap_or(step);
    let after = asked + CHANGE..asked + step;
    let bytes: usize =
        p.at.iter()
            .zip(&p.sizes)
            .filter(|(at, _)| after.contains(*at))
            .map(|(_, size)| size)
            .sum();
    let count = p.at.iter().filter(|at| after.contains(*at)).count();
    let seconds = (step - CHANGE).as_secs_f64();
    let (rate, sent) = (count as f64 / seconds, bytes as f64 / 125.0 / seconds);
    // In so short a time one complete picture is a large part of the slow choice.
    let one = p.largest[0] as f64 / 125.0 / seconds;
    // Three at the highest rate may be more than the board can do. That is to be seen, not an error.
    let least = if viewers > 1 { 0.5 } else { 0.9 };
    r.check(
        longest < Duration::from_secs(1)
            && rate > fps * least - 0.5
            && rate < fps * 1.1 + 0.5
            && sent - one < kbps * 1.5,
        &format!(
            "{who}: no picture for {} ms, then {rate:.1} pictures/s of {fps} and {sent:.0} kbit/s of {kbps}",
            longest.as_millis()
        ),
    );
}
