//! Types like a person while somebody watches the screen with another one of these programs, so that one can see on the attached computer whether a key repeats that nobody
//! held for long. What it types are only small letters and spaces, and at the end Return.

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use futures_util::SinkExt;
use gluur_client::{Page, watch};
use tokio::time::{interval, sleep};
use tokio_tungstenite::tungstenite::Message;

use crate::choices::{SMOOTH, choose, ready};
use crate::update::enter;
use crate::{Report, part};

pub const LINE: &str = "the quick brown fox jumps over the lazy dog ";
const HOLD: Duration = Duration::from_millis(70);
const GAP: Duration = Duration::from_millis(50);

/// `age`: how long it is down, which the pages up to 0.1.0-rc.6 did not say.
async fn keys(page: &mut Page, key: u8, age: Option<Duration>) {
    let mut report = vec![if age.is_some() { 7 } else { 1 }, 0, key, 0, 0, 0, 0, 0];
    if let Some(age) = age {
        report.extend([(age.as_millis() / 4).min(255) as u8, 0, 0, 0, 0, 0]);
    }
    let _ = page.send(Message::Binary(report.into())).await;
}

/// `beat`: how often the page confirms a key that is down.
pub async fn run(address: SocketAddr, lines: usize, beat: Duration) -> u32 {
    let mut r = Report {
        failed: 0,
        expected: 0.0,
    };
    // Another one of these programs may be here at the same time.
    let (c, _) = enter(address).await;
    let mut desk = c.page().await;
    ready(&mut desk).await;
    // Pages up to 0.1.0-rc.6 confirmed it every second, and the server let go only after some seconds.
    let ages = beat < Duration::from_secs(1);
    choose(&mut desk, SMOOTH.0).await;
    // Time for whoever watches to begin.
    sleep(Duration::from_secs(4)).await;
    let mut held = {
        let mut held = Vec::new();
        for letter in LINE.repeat(lines).bytes() {
            let key = if letter == b' ' {
                44
            } else {
                letter - b'a' + 4
            };
            let start = Instant::now();
            let mut beats = interval(beat);
            let up = sleep(HOLD);
            tokio::pin!(up);
            loop {
                tokio::select! {
                    _ = &mut up => break,
                    _ = beats.tick() => keys(&mut desk, key, ages.then(|| start.elapsed())).await,
                }
            }
            keys(&mut desk, 0, ages.then_some(Duration::ZERO)).await;
            held.push(start.elapsed());
            sleep(GAP).await;
        }
        keys(&mut desk, 40, ages.then_some(Duration::ZERO)).await;
        sleep(HOLD).await;
        keys(&mut desk, 0, ages.then_some(Duration::ZERO)).await;
        sleep(Duration::from_millis(300)).await;
        held
    };
    held.sort();
    let text = format!(
        "{} letters; held for {:.0} ms, 99% at most {:.0}, longest {:.0}",
        held.len(),
        part(&held, 50),
        part(&held, 99),
        part(&held, 100)
    );
    r.check(!held.is_empty(), &text);
    r.failed
}

/// Only watches. It is a program of its own, because the pictures would hold up who types.
pub async fn look(address: SocketAddr, time: Duration) -> u32 {
    let mut r = Report {
        failed: 0,
        expected: 0.0,
    };
    let (c, _) = enter(address).await;
    let p = watch(&mut c.page().await, usize::MAX, time).await;
    r.until_the_end("watching", &p);
    let gaps = p.gaps();
    println!(
        "info  {:.1} pictures/s, longest gap {:.0} ms",
        p.rate(),
        part(&gaps, 100)
    );
    r.failed
}
