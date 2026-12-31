//! Erasing all settings, with a program that stands for the system. What the system then does is tested in the repository of the system.

mod common;
#[path = "common/device.rs"]
mod device;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use common::{PASSWORD, Server};
use device::Device;
use gluur_client::Client;
use hyper::StatusCode;
use serde_json::{Value, json};

const WISH: &str = "system/factory-reset";

async fn is_possible(c: &mut Client) -> bool {
    let (status, v) = c.call("GET", "/api/reset", None).await;
    assert_eq!(status, StatusCode::OK);
    v["possible"] == true
}

async fn erase(c: &mut Client, images: bool, password: &str) -> (StatusCode, Value) {
    let b = json!({ "images": images, "password": password });
    c.call("POST", "/api/reset", Some(b)).await
}

async fn device() -> (Device, Client) {
    let d = Device::prepared(|f| fs::write(f.join("gluur-factory-reset"), "possible\n").unwrap());
    let mut c = d.server.owner().await;
    // The first administrator brings the password of `root`, and the program runs for that a moment later.
    common::eventually("the program ran for the password of root", || {
        d.runs().iter().any(|r| r.contains("$6$")).then_some(())
    });
    for _ in 0..100 {
        if is_possible(&mut c).await {
            return (d, c);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the system says that it is possible");
}

#[tokio::test]
async fn without_a_word_from_the_system_nobody_can_ask_for_it() {
    let server = Server::start();
    let mut c = server.owner().await;
    assert!(!is_possible(&mut c).await);
    let (status, v) = erase(&mut c, false, PASSWORD).await;
    assert_eq!(
        (status, &v["error"]),
        (StatusCode::CONFLICT, &json!("no-reset"))
    );
}

#[tokio::test]
async fn the_system_says_when_something_is_left() {
    let (d, mut c) = device().await;
    let left = async |c: &mut Client| c.call("GET", "/api/reset", None).await.1;
    let now = json!({ "possible": true, "unfinished": false });
    assert_eq!(left(&mut c).await, now);
    fs::write(d.path("gluur-factory-reset"), "possible\nunfinished\n").unwrap();
    let now = json!({ "possible": true, "unfinished": true });
    for _ in 0..100 {
        if left(&mut c).await == now {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("nobody hears of it");
}

#[tokio::test]
async fn an_administrator_asks_for_it_with_the_password() {
    let (d, mut c) = device().await;
    let runs = d.runs().len();
    let (status, v) = erase(&mut c, false, "another password").await;
    assert_eq!(
        (status, &v["error"]),
        (StatusCode::FORBIDDEN, &json!("wrong"))
    );
    // Nobody loses images because a page forgot to ask.
    let forgot = json!({ "password": PASSWORD });
    let (status, _) = c.call("POST", "/api/reset", Some(forgot)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!((d.read(WISH), d.runs().len()), (None, runs));

    for (images, text) in [(false, "erase\n"), (true, "erase images\n")] {
        let (status, _) = erase(&mut c, images, PASSWORD).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(d.read(WISH).as_deref(), Some(text));
        let mode = fs::metadata(d.path(WISH)).unwrap().permissions().mode();
        assert_eq!(mode & 0o7777, 0o600);
    }
    assert_eq!(d.runs().len(), runs + 2);
}

#[tokio::test]
async fn the_page_hears_when_the_system_does_not_do_it() {
    let (d, mut c) = device().await;
    d.mode("no-reset");
    let (status, v) = erase(&mut c, false, PASSWORD).await;
    assert_eq!(
        (status, &v["error"]),
        (StatusCode::BAD_GATEWAY, &json!("system"))
    );
    assert_eq!(d.read(WISH), None);
}
