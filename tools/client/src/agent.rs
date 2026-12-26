//! Screenshots as an AI agent gets them, and how long they take. This sends no input to the computer.

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use base64::Engine;
use base64::prelude::BASE64_STANDARD as BASE64;
use gluur_client::{Client, Pictures, watch};
use http_body_util::Full;
use hyper::Request;
use serde_json::{Value, json};

use crate::{Report, update};

/// What a tool answers.
async fn tool(c: &Client, token: &str, name: &str, arguments: Value) -> Value {
    let params = json!({ "name": name, "arguments": arguments });
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": params });
    let r = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {token}"))
        .body(Full::from(body.to_string()))
        .unwrap();
    let r = c.send(r).await;
    let v: Value = serde_json::from_slice(r.body()).unwrap_or_default();
    v["result"].clone()
}

/// Takes one, writes it, and says whether that worked, how large it is and how long it took.
async fn screenshot(c: &Client, token: &str, arguments: Value, file: &str) -> (bool, String) {
    let start = Instant::now();
    let got = tool(c, token, "screenshot", arguments).await;
    let time = start.elapsed().as_millis();
    let data = got["content"][0]["data"].as_str().unwrap_or_default();
    let jpeg = BASE64.decode(data).unwrap_or_default();
    let good = jpeg.starts_with(&[0xff, 0xd8]) && jpeg.ends_with(&[0xff, 0xd9]);
    let about = got["content"]
        .as_array()
        .and_then(|c| c.last()?["text"].as_str());
    let about = about.unwrap_or("no answer").split('.').next();
    let mut text = format!(
        "{} bytes after {time} ms. {}",
        jpeg.len(),
        about.unwrap_or_default()
    );
    if good && let Err(e) = std::fs::write(file, jpeg) {
        text += &format!(". {file}: {e}");
        return (false, text);
    }
    (good, text)
}

/// When each picture came and when the next one did, in the order of time.
fn pauses(p: &Pictures) -> impl Iterator<Item = (Duration, Duration)> {
    p.at.windows(2).map(|w| (w[0], w[1]))
}

/// How the video of a viewer was.
fn video(r: &mut Report, when: &str, p: &Pictures) {
    let (gaps, delays) = (p.gaps(), p.delays());
    let longest = pauses(p).max_by_key(|(from, to)| *to - *from);
    let text = format!(
        "{when}: {:.1} pictures/s, gap 99% {:.0} ms, longest {:.0} ms at {:.1} s, extra delay 99% {:.0} ms, longest {:.0} ms, {} of {} packets lost, {} breaks",
        p.rate(),
        crate::part(&gaps, 99),
        crate::part(&gaps, 100),
        longest.map_or(0.0, |(from, _)| from.as_secs_f64()),
        crate::part(&delays, 99),
        crate::part(&delays, 100),
        p.lost,
        p.packets,
        p.breaks
    );
    r.check(p.at.len() > 1, &text);
    r.until_the_end(when, p);
}

/// Somebody watches over WebRTC, first alone and then while screenshots are taken.
async fn watched(r: &mut Report, c: &Client, token: &str, name: &str) {
    const COUNT: u32 = 8;
    let mut page = c.page().await;
    let alone = watch(&mut page, usize::MAX, Duration::from_secs(10)).await;
    drop(page);
    video(r, "without screenshots", &alone);

    let mut page = c.page().await;
    let start = Instant::now();
    let take = async {
        let mut all = Vec::new();
        for i in 0..COUNT {
            // So that each can be seen in the video by itself, if the board is fast enough.
            let begin = Duration::from_millis(1000) + Duration::from_millis(2300) * i;
            tokio::time::sleep(begin.saturating_sub(start.elapsed())).await;
            let from = start.elapsed();
            let file = format!("{name}-{i}.jpg");
            let (good, text) = screenshot(c, token, json!({}), &file).await;
            all.push((good, text, from..start.elapsed()));
        }
        all
    };
    let time = Duration::from_secs(20);
    let (beside, all) = tokio::join!(watch(&mut page, usize::MAX, time), take);
    video(r, "with screenshots", &beside);
    for (i, (good, text, when)) in all.into_iter().enumerate() {
        // What a person sees of this one. The video reacts a moment later, too.
        let end = when.end + Duration::from_millis(200);
        let near = pauses(&beside).filter(|(a, b)| *b > when.start && *a < end);
        let gap = near.map(|(a, b)| b - a).max().unwrap_or_default();
        r.check(
            good,
            &format!(
                "screenshot {i}: {text}. Begun at {:.1} s, longest gap meanwhile {:.0} ms",
                when.start.as_secs_f64(),
                gap.as_secs_f64() * 1000.0
            ),
        );
        if when.end > time {
            println!("info  screenshot {i} ended after the viewer did");
        }
    }
}

/// Lets programs in, makes a token, takes pictures and puts everything back.
pub async fn screenshots(address: SocketAddr, name: &str, beside: bool) -> u32 {
    let mut r = Report {
        failed: 0,
        expected: 0.0,
    };
    let (mut c, password) = update::enter(address).await;
    let before = c.call("GET", "/api/tokens", None).await.1;
    let on = json!({ "on": true, "password": password });
    let (status, _) = c.call("POST", "/api/mcp", Some(on)).await;
    r.check(status.is_success(), "programs may come in");
    let new = json!({ "name": "gluur-peep", "days": null, "password": password });
    let made = c.call("POST", "/api/tokens", Some(new)).await.1;
    let token = made["token"].as_str().unwrap_or_default().to_owned();
    r.check(!token.is_empty(), "a token");

    if beside {
        watched(&mut r, &c, &token, name).await;
    } else {
        let part = json!({ "region": { "x": 0, "y": 0, "width": 320, "height": 200 } });
        for (i, arguments) in [json!({}), json!({}), part].into_iter().enumerate() {
            let (good, text) = screenshot(&c, &token, arguments, &format!("{name}-{i}.jpg")).await;
            r.check(good, &format!("screenshot {i}: {text}"));
        }
    }
    let status = tool(&c, &token, "status", json!({})).await;
    println!(
        "info  {}",
        status["content"][0]["text"].as_str().unwrap_or("no status")
    );

    let list = c.call("GET", "/api/tokens", None).await.1;
    for t in list["tokens"].as_array().into_iter().flatten() {
        if t["name"] == "gluur-peep" {
            let path = format!("/api/tokens/{}", t["id"].as_str().unwrap_or_default());
            c.call("DELETE", &path, Some(json!({}))).await;
        }
    }
    let gone = tool(&c, &token, "status", json!({})).await.is_null();
    r.check(gone, "the token is removed");
    if before["on"] == false {
        c.call("POST", "/api/mcp", Some(json!({ "on": false })))
            .await;
    }
    r.failed
}
