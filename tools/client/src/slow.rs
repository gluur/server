//! How the picture and the keys behave when both have to go through one slow connection, as where WebRTC is blocked. It presses Caps Lock, because the computer
//! answers that with its lights.

use std::net::SocketAddr;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use gluur_client::weak::{Link, Weak};
use gluur_client::{Client, Page, direct, heard};
use serde_json::{Value, json};
use tokio::time::{Instant, sleep_until};
use tokio_tungstenite::tungstenite::Message;

use crate::{Report, enter, part, password};

const CAPS_LOCK: u8 = 0x39;

#[derive(Default)]
struct Seen {
    /// From the key to the computer, and until the page knows it.
    there: Vec<Duration>,
    back: Vec<Duration>,
    lost: usize,
    ages: Vec<Duration>,
    gaps: Vec<Duration>,
    bytes: usize,
}

fn caps(m: &Value) -> Option<bool> {
    (m["type"] == "control").then(|| m["locks"]["caps"].as_bool())?
}

async fn press(page: &mut Page, down: bool) {
    let mut m = vec![0; 14];
    (m[0], m[2]) = (7, if down { CAPS_LOCK } else { 0 });
    let _ = page.send(Message::binary(m)).await;
}

/// `zero`: when the clock of the pictures was 0.
/// `caps_on`: what both pages know of Caps Lock.
async fn look(
    page: &mut Page,
    near: &mut Page,
    caps_on: &mut [Option<bool>; 2],
    time: Duration,
    zero: Instant,
) -> Seen {
    let [here_is, near_is] = caps_on;
    let mut s = Seen::default();
    let end = Instant::now() + time;
    let mut next = Instant::now() + Duration::from_millis(500);
    let mut down = false;
    let (mut pressed, mut there, mut back) = (next, true, true);
    let mut last = None;
    while Instant::now() < end {
        tokio::select! {
            () = sleep_until(next) => {
                down = !down;
                if down {
                    // One at a time.
                    if !back && pressed.elapsed() < Duration::from_secs(10) {
                        down = false;
                        next += Duration::from_millis(50);
                        continue;
                    }
                    s.lost += usize::from(!back);
                    (pressed, there, back) = (Instant::now(), false, false);
                }
                press(page, down).await;
                next = Instant::now() + Duration::from_millis(if down { 60 } else { 640 });
            }
            m = near.next() => {
                let Some(Ok(m)) = m else { break };
                let Message::Text(t) = m else { continue };
                let v: Value = serde_json::from_str(&t).unwrap_or_default();
                let new = caps(&v);
                if new.is_some() && new != *near_is {
                    if near_is.is_some() && !there {
                        s.there.push(pressed.elapsed());
                        there = true;
                    }
                    *near_is = new;
                }
            }
            m = page.next() => {
                let Some(Ok(m)) = m else { break };
                match m {
                    Message::Text(t) => {
                        let v: Value = serde_json::from_str(&t).unwrap_or_default();
                        heard(page, &v).await;
                        let new = caps(&v);
                        if new.is_some() && new != *here_is {
                            if here_is.is_some() && !back {
                                s.back.push(pressed.elapsed());
                                back = true;
                            }
                            *here_is = new;
                        }
                    }
                    Message::Binary(b) if b.len() > 9 => {
                        let made = u64::from_le_bytes(b[1..9].try_into().unwrap_or_default());
                        let now = Instant::now();
                        s.ages.push(now.saturating_duration_since(zero + Duration::from_micros(made)));
                        s.gaps.extend(last.replace(now).map(|l| now - l));
                        s.bytes += b.len();
                    }
                    _ => {}
                }
            }
        }
    }
    press(page, false).await;
    s
}

pub async fn run(address: SocketAddr, kbits: u32, time: Duration) -> u32 {
    let mut r = Report {
        failed: 0,
        expected: 0.0,
    };
    let Some(c) = enter(address, &password()).await else {
        r.check(false, "no login");
        return r.failed;
    };
    let start = Instant::now();
    let good = direct(&mut c.page().await, usize::MAX, Duration::from_secs(5)).await;
    let first = good.at.iter().zip(&good.made);
    let zero = first
        .map(|(at, made)| start + *at - Duration::from_secs_f64(*made))
        .min();
    let Some(zero) = zero else {
        r.check(false, "no pictures");
        return r.failed;
    };
    println!("info  a good network: {:.1} pictures/s", good.rate());
    let link = Link {
        delay: (5, 15),
        rate: f64::from(kbits) * 125.0,
        ..Link::GOOD
    };
    let any = SocketAddr::from(([127, 0, 0, 1], 0));
    let weak = match Weak::new(any, address, link) {
        Ok(w) => w,
        Err(e) => {
            r.check(false, &format!("no network: {e}"));
            return r.failed;
        }
    };
    let far = Client {
        address: weak.address,
        ..c.clone()
    };
    let mut near = c.page().await;
    let mut page = far.page().await;
    let _ = page
        .send(Message::text(json!({ "type": "control" }).to_string()))
        .await;
    let mut caps_on = [None; 2];
    for pictures in [false, true] {
        if pictures {
            let m = json!({ "type": "direct" }).to_string();
            let _ = page.send(Message::text(m)).await;
        }
        let mut s = look(&mut page, &mut near, &mut caps_on, time, zero).await;
        for all in [&mut s.there, &mut s.back, &mut s.ages, &mut s.gaps] {
            all.sort();
        }
        let of = |all: &[Duration]| {
            format!(
                "{:.0} ms, 95% {:.0}, longest {:.0}",
                part(all, 50),
                part(all, 95),
                part(all, 100)
            )
        };
        let who = if pictures { "with" } else { "without" };
        println!("info  {who} pictures, {} keys", s.there.len());
        println!("info    from the key to the computer {}", of(&s.there));
        println!("info    until the page knows it {}", of(&s.back));
        if pictures {
            println!(
                "info    {:.1} pictures/s, {:.0} kbit/s, age {}, gaps {}",
                s.ages.len() as f64 / time.as_secs_f64(),
                s.bytes as f64 / 125.0 / time.as_secs_f64(),
                of(&s.ages),
                of(&s.gaps)
            );
        }
        let text = format!("{who} pictures: each key is answered, {} are not", s.lost);
        r.check(s.lost == 0 && s.back.len() > 2, &text);
    }
    r.failed
}
