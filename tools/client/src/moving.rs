//! A moving picture with each choice of the quality: how much arrives, and a sample of it to look at.

use std::net::SocketAddr;
use std::time::Duration;

use gluur_client::{Pictures, Way, watch_through};

use crate::choices::{SHARP, SLOW, SMOOTH, choose, rate, ready};
use crate::{Report, enter, part, password};

/// After a change the encoder begins again. That is not what is measured here.
const CHANGE: Duration = Duration::from_secs(2);
/// The changes of a picture that moves need at least this part of the limit. With less, the test says nothing.
const MOVES: f64 = 0.1;

pub async fn run(address: SocketAddr, code: &str, name: &str, time: Duration) -> u32 {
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
    for (choice, most, kbps) in [SHARP, SMOOTH, SLOW] {
        let who = format!("{name}, {choice}");
        choose(&mut desk, choice).await;
        r.expected = rate(&mut desk, most).await;
        tokio::time::sleep(CHANGE).await;
        let mut page = c.page().await;
        let way = Way {
            // With the slow choice complete pictures are rare, and the sample begins with one.
            keep: if choice == SLOW.0 {
                Duration::ZERO..time * 2 / 3
            } else {
                time / 3..time * 2 / 3
            },
            ..Way::default()
        };
        let p = watch_through(&mut page, usize::MAX, time, way).await;
        r.pictures(&who, &p, 0.9);
        let all = p.sizes.iter().sum::<usize>() as f64 / 125.0 / time.as_secs_f64();
        let mut seconds = by_second(&p, time);
        seconds.sort_by(f64::total_cmp);
        let middle = seconds.get(seconds.len() / 2).copied().unwrap_or(0.0);
        let most = seconds.last().copied().unwrap_or(0.0);
        let text = format!(
            "{who}: {all:.0} kbit/s of {kbps}; one second has {middle:.0} in the middle and {most:.0} at most"
        );
        r.check(all < kbps * 1.5, &text);
        let changes = p.changes as f64 / 125.0 / time.as_secs_f64();
        let text = format!("{who}: {changes:.0} kbit/s of that are changes, so the picture moves");
        r.check(changes > kbps * MOVES, &text);
        let [complete, other] = p.largest;
        println!(
            "info  {who}: the largest complete picture has {complete} bytes, the largest other one {other}"
        );
        let gap = part(&p.gaps(), 100);
        r.check(gap < 1000.0, &format!("{who}: longest gap {gap:.0} ms"));
        let file = format!("sample-{name}-{choice}.h264");
        let stored = !p.sample.is_empty() && std::fs::write(&file, &p.sample).is_ok();
        let text = format!(
            "{file}: {} bytes, {:.0} pictures/s",
            p.sample.len(),
            p.rate()
        );
        r.check(stored, &text);
    }
    // As it was.
    choose(&mut desk, SHARP.0).await;
    tokio::time::sleep(CHANGE).await;
    r.failed
}

/// Kilobits in each whole second.
fn by_second(p: &Pictures, time: Duration) -> Vec<f64> {
    let mut all = vec![0.0; time.as_secs() as usize];
    for (at, size) in p.at.iter().zip(&p.sizes) {
        if let Some(s) = all.get_mut(at.as_secs() as usize) {
            *s += *size as f64 / 125.0;
        }
    }
    all
}
