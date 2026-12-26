//! Screenshots as an AI agent gets them, and how long they take. This sends no input to the computer.

use std::net::SocketAddr;
use std::time::Instant;

use base64::Engine;
use base64::prelude::BASE64_STANDARD as BASE64;
use gluur_client::Client;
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

/// Lets programs in, makes a token, takes pictures and puts everything back.
pub async fn screenshots(address: SocketAddr, name: &str) -> u32 {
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

    let part = json!({ "region": { "x": 0, "y": 0, "width": 320, "height": 200 } });
    for (i, arguments) in [json!({}), json!({}), part].into_iter().enumerate() {
        let start = Instant::now();
        let got = tool(&c, &token, "screenshot", arguments).await;
        let time = start.elapsed().as_millis();
        let data = got["content"][0]["data"].as_str().unwrap_or_default();
        let jpeg = BASE64.decode(data).unwrap_or_default();
        let good = jpeg.starts_with(&[0xff, 0xd8]) && jpeg.ends_with(&[0xff, 0xd9]);
        let about = got["content"]
            .as_array()
            .and_then(|c| c.last()?["text"].as_str());
        let about = about
            .unwrap_or("no answer")
            .split('.')
            .next()
            .unwrap_or_default();
        r.check(
            good,
            &format!(
                "screenshot {i}: {} bytes after {time} ms. {about}",
                jpeg.len()
            ),
        );
        if good && let Err(e) = std::fs::write(format!("{name}-{i}.jpg"), jpeg) {
            r.check(false, &format!("{name}-{i}.jpg: {e}"));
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
