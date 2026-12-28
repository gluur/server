//! Installs an update and visits the device afterwards.

use std::fs::OpenOptions;
use std::io::Write;
use std::net::SocketAddr;
use std::os::unix::fs::OpenOptionsExt;

use gluur_client::Client;
use http_body_util::Full;
use hyper::Request;
use serde_json::{Value, json};

use crate::Report;

/// The password of the setup, for later visits. It is random, so that no device is left with one that others know.
const KEPT: &str = "gluur-peep.password";

/// Sets up the server, or logs in when it has a user. Returns the password too.
pub async fn enter(address: SocketAddr) -> (Client, String) {
    let mut c = Client {
        address,
        cookie: None,
    };
    let (_, state) = c.call("GET", "/api/state", None).await;
    let (status, password) = if state["setup"] == false {
        let password = std::fs::read_to_string(KEPT).expect(KEPT);
        (c.login(&password).await.0, password)
    } else {
        let password = crate::password();
        let mut o = OpenOptions::new();
        let file = o.write(true).create(true).truncate(true).mode(0o600);
        let mut file = file.open(KEPT).expect(KEPT);
        file.write_all(password.as_bytes()).expect(KEPT);
        (c.setup(&password).await.0, password)
    };
    assert!(status.is_success(), "no login: {status}");
    (c, password)
}

pub async fn update(address: SocketAddr, file: &str) -> u32 {
    let mut r = Report {
        failed: 0,
        expected: 0.0,
    };
    let (mut c, password) = enter(address).await;
    let password = json!({ "password": password });
    let (_, body) = c.call("POST", "/api/update/permit", Some(password)).await;
    let request = Request::builder()
        .method("PUT")
        .uri("/api/update")
        .header("origin", c.origin())
        .header("update-permit", body["permit"].as_str().unwrap_or(""));
    let data = std::fs::read(file).unwrap();
    let (size, start) = (data.len(), std::time::Instant::now());
    let answer = c.send(request.body(Full::from(data)).unwrap()).await;
    let body: Value = serde_json::from_slice(answer.body()).unwrap_or(Value::Null);
    let text = format!(
        "the device took {file}, {size} bytes in {:.1} s: {body}",
        start.elapsed().as_secs_f64()
    );
    r.check(answer.status().is_success(), &text);
    r.failed
}

/// Opens the page as a person does, and checks the version.
pub async fn visit(address: SocketAddr, version: &str) -> u32 {
    let mut r = Report {
        failed: 0,
        expected: 0.0,
    };
    let (mut c, _) = enter(address).await;
    let _page = c.page().await;
    let (_, info) = c.call("GET", "/api/update", None).await;
    r.check(info["version"] == version, &format!("it runs {info}"));
    // The device hears of the visit.
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    r.failed
}

/// Lets the device get this version from GitHub, as the button on the page does, and prints how it ended.
pub async fn fetch(address: SocketAddr, kind: &str, version: &str) -> u32 {
    let (mut c, _) = enter(address).await;
    let what = serde_json::json!({ "kind": kind, "version": version });
    let (status, mut answer) = c.call("POST", "/api/update/fetch", Some(what)).await;
    if !status.is_success() {
        println!("error {}", answer["error"].as_str().unwrap_or_default());
        return 1;
    }
    loop {
        let is = &answer["fetch"];
        let step = is["step"].as_str().unwrap_or_default();
        match step {
            "failed" => {
                println!("failed {}", is["why"].as_str().unwrap_or_default());
                return 1;
            }
            "restart" => {
                println!("restart");
                return 0;
            }
            _ => {}
        }
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        answer = c.call("GET", "/api/update/fetch", None).await.1;
    }
}
