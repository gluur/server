//! `gluur-peep ... act`: does what the page does, one step after the other, and prints what the server says about the drive.

use std::net::SocketAddr;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use gluur_client::{Page, heard};
use serde_json::Value;
use tokio::time::{Instant, timeout_at};
use tokio_tungstenite::tungstenite::Message;

/// Listens for so long, as the page does all the time.
async fn listen(page: &mut Page, time: Duration, last: &mut Value) -> bool {
    let end = Instant::now() + time;
    while let Ok(m) = timeout_at(end, page.next()).await {
        let Some(Ok(m)) = m else { return false };
        let Message::Text(t) = m else { continue };
        let v: Value = serde_json::from_str(&t).unwrap_or_default();
        heard(page, &v).await;
        if v["type"] == "typing" || v["type"] == "error" {
            println!("info  {t}");
        }
        if v["type"] == "control" && v["drive"] != *last {
            *last = v["drive"].clone();
            println!("info  drive {last}");
        }
    }
    true
}

/// A step is JSON, bytes of the input as hexadecimal digits, or `wait:<ms>`.
pub async fn act(address: SocketAddr, steps: &[&str]) -> u32 {
    let (c, _) = crate::update::enter(address).await;
    let mut page = c.page().await;
    let mut last = Value::Null;
    listen(&mut page, Duration::from_secs(1), &mut last).await;
    for step in steps {
        let (m, wait) = if let Some(ms) = step.strip_prefix("wait:") {
            (None, ms.parse().expect("milliseconds"))
        } else if step.starts_with('{') {
            (Some(Message::text(step.to_string())), 20)
        } else {
            let byte = |i| u8::from_str_radix(&step[i..i + 2], 16).expect("hexadecimal");
            let data: Vec<u8> = (0..step.len()).step_by(2).map(byte).collect();
            (Some(Message::binary(data)), 20)
        };
        if let Some(m) = m
            && page.send(m).await.is_err()
        {
            println!("FAIL  the connection ended before {step}");
            return 1;
        }
        if !listen(&mut page, Duration::from_millis(wait), &mut last).await {
            println!("FAIL  the connection ended after {step}");
            return 1;
        }
    }
    0
}
