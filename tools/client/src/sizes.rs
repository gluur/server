//! Watches while the size of the computer's screen changes.

use std::net::SocketAddr;
use std::path::Path;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use gluur_client::Page;
use gluur_core::sizes::Size;
use rusty_h264_decoder::Decoder;
use serde_json::Value;
use tokio_tungstenite::tungstenite::Message;

use crate::{Report, update::enter};

/// A board that cannot ask for the size tries all of them, and each try takes some seconds.
const LIMIT: Duration = Duration::from_secs(300);
/// Then pictures must come for so long.
const WATCH: Duration = Duration::from_secs(4);

/// The next message, if it comes before `end`.
async fn next(page: &mut Page, end: Instant) -> Result<Option<Message>, String> {
    match tokio::time::timeout_at(end.into(), page.next()).await {
        Err(_) => Ok(None),
        Ok(Some(Ok(m))) if !m.is_close() => Ok(Some(m)),
        Ok(_) => Err("the server closed the live connection".into()),
    }
}

/// Waits for the size, takes pictures, and stores the brightness of the first one, for a look at whether it is straight.
async fn one(page: &mut Page, size: Size, folder: &Path) -> Result<String, String> {
    let began = Instant::now();
    let end = began + LIMIT;
    let mut said = Value::Null;
    let is = |v: &Value| v["width"] == size.width && v["height"] == size.height;
    while !is(&said) {
        let m = next(page, end)
            .await?
            .ok_or(format!("the server never said this size, last {said}"))?;
        if let Message::Text(t) = m {
            let v: Value = serde_json::from_str(&t).unwrap_or_default();
            if v["type"] == "signal" {
                println!(
                    "info  {size}: after {:.1} s {v}",
                    began.elapsed().as_secs_f64()
                );
                said = v;
            }
        }
    }
    let known = began.elapsed();
    let mut first: Option<(Duration, Vec<u8>)> = None;
    let (mut count, mut from) = (0u32, Instant::now());
    // A picture must come soon now, and then more of them.
    while from.elapsed() < WATCH {
        match next(page, from + WATCH).await? {
            Some(Message::Binary(b)) if b.len() > 9 => {
                if first.is_none() {
                    if b[0] == 0 {
                        continue;
                    }
                    first = Some((began.elapsed(), b[9..].to_vec()));
                    from = Instant::now();
                }
                count += 1;
            }
            Some(Message::Text(t)) => {
                let v: Value = serde_json::from_str(&t).unwrap_or_default();
                if v["type"] == "signal" && !is(&v) {
                    return Err(format!("the size changed again: {v}"));
                }
            }
            Some(_) => {}
            None => break,
        }
    }
    let (time, data) = first.ok_or("no complete picture")?;
    let f = Decoder::new()
        .decode(&data)
        .ok()
        .flatten()
        .ok_or("the picture cannot be decoded")?;
    if (f.width, f.height) != (size.width.into(), size.height.into()) {
        return Err(format!("the picture has {}x{}", f.width, f.height));
    }
    let file = folder.join(format!("size-{size}.pgm"));
    let mut grey = format!("P5\n{} {}\n255\n", f.width, f.height).into_bytes();
    grey.extend(&f.y);
    std::fs::write(&file, grey).map_err(|e| format!("{}: {e}", file.display()))?;
    let rate = f64::from(count) / WATCH.as_secs_f64();
    if count < 2 {
        return Err("only one picture".into());
    }
    Ok(format!(
        "known after {:.1} s, first picture after {:.1} s, {rate:.1} pictures/s, stored in {}",
        known.as_secs_f64(),
        time.as_secs_f64(),
        file.display()
    ))
}

/// Stops at the first one that does not work.
pub async fn run(address: SocketAddr, sizes: &[Size], folder: &Path) -> u32 {
    let mut r = Report {
        failed: 0,
        expected: 0.0,
    };
    // The password is kept, so that a test can go on with the sizes that are left.
    let (c, _) = enter(address).await;
    for size in sizes {
        println!(
            "info  {size}: the computer should use it now, or within {} s",
            LIMIT.as_secs()
        );
        // A new page each time hears the size that is there already.
        let mut page = c.page().await;
        let asked = page.send(Message::text(r#"{"type":"direct"}"#)).await;
        let result = match asked {
            Ok(()) => one(&mut page, *size, folder).await,
            Err(e) => Err(e.to_string()),
        };
        let (ok, text) = result.map_or_else(|e| (false, e), |t| (true, t));
        r.check(ok, &format!("{size}: {text}"));
        if !ok {
            break;
        }
    }
    r.failed
}
