//! The computer changes the size of its screen, and the server follows. The simulated board works like one that must be set up for a size
//! and gets no pictures with another one.

mod common;

use std::time::{Duration, Instant};

use common::{Server, ask, eventually, has_control};
use futures_util::{SinkExt, StreamExt};
use gluur_client::{Page, direct};
use gluur_core::sizes::{COMMON, Size};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

const LIMIT: Duration = Duration::from_secs(40);

/// Watches until the server says this about the signal. All sizes in turn can take a while.
async fn says(page: &mut Page, what: &str, f: impl Fn(&Value) -> bool) {
    let mut last = Value::Null;
    let found = async {
        while let Some(Ok(m)) = page.next().await {
            let Message::Text(t) = m else { continue };
            let v: Value = serde_json::from_str(&t).unwrap();
            if v["type"] == "signal" {
                if f(&v) {
                    return;
                }
                last = v;
            }
        }
        panic!("the page was closed");
    };
    let done = tokio::time::timeout(LIMIT, found).await;
    assert!(done.is_ok(), "not heard: {what}; last: {last}");
}

async fn opened(server: &Server) -> Page {
    let mut page = server.owner().await.page().await;
    has_control(&mut page).await;
    ask(&mut page, json!({ "type": "direct" })).await;
    page
}

/// The server says this size, and the page gets a complete picture and more.
async fn shows(page: &mut Page, size: Size) {
    let is = |v: &Value| v["width"] == size.width && v["height"] == size.height;
    let began = Instant::now();
    says(page, &format!("the size {size}"), is).await;
    let got = direct(page, 5, LIMIT).await;
    assert_eq!((got.at.len(), got.first), (5, vec![7, 8, 5]), "{size}");
    println!("{size} after {:?}", began.elapsed());
}

fn starts(server: &Server) -> usize {
    server.output.text().matches("starts again for").count()
}

#[tokio::test]
async fn each_size_is_shown_when_the_receiver_knows_it() {
    let server = Server::start();
    let mut page = opened(&server).await;
    for size in COMMON
        .into_iter()
        .filter(|s| *s != COMMON[1])
        .chain([COMMON[1]])
    {
        server.size(&format!("{size} {size}"));
        shows(&mut page, size).await;
        // The mouse still goes to the same part of the screen, and the page keeps control.
        let at = size.width / 2;
        let [low, high] = at.to_le_bytes();
        page.send(Message::binary(vec![2, 0, low, high, 0, 0, 0]))
            .await
            .unwrap();
        eventually("the mouse arrives", || {
            server
                .record()
                .ends_with(&format!("mouse 00 {at} 0 0\n"))
                .then_some(())
        });
    }
    assert_eq!(starts(&server), COMMON.len(), "one new start for each size");
}

#[tokio::test]
async fn sizes_are_found_without_a_receiver_that_knows_them() {
    let server = Server::start();
    let mut page = opened(&server).await;
    // A computer that starts: the firmware, a text screen, the system. And the last one in the list.
    for i in [2, 5, 0, 17, 1] {
        server.size(&COMMON[i].to_string());
        shows(&mut page, COMMON[i]).await;
    }
}

#[tokio::test]
async fn quick_changes_and_an_unplugged_cable_end_well() {
    let server = Server::start();
    let computer = server.dir.0.join("sim/sim-computer");
    let mut page = opened(&server).await;
    for i in 0..40u64 {
        server.size(&COMMON[(i * 7 % 18) as usize].to_string());
        if i % 5 == 0 {
            std::fs::write(&computer, if i % 10 == 0 { "off" } else { "on " }).unwrap();
        }
        tokio::time::sleep(Duration::from_millis(20 + i * 37 % 300)).await;
    }
    std::fs::write(&computer, "off").unwrap();
    let nothing = |v: &Value| v["known"] == true && v["width"] == 0 && v["wrong"].is_null();
    says(&mut page, "that there is no signal", nothing).await;
    // Without a signal nothing starts again.
    let before = starts(&server);
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(starts(&server), before);
    server.size("1024x768");
    std::fs::write(&computer, "on ").unwrap();
    shows(&mut page, COMMON[2]).await;
    assert!(!server.output.text().contains("panicked"));
}

#[tokio::test]
async fn a_size_that_does_not_work_is_named() {
    let server = Server::start();
    let mut page = opened(&server).await;
    for (size, wide, high) in [("1366x768", 1366, 768), ("3840x2160", 3840, 2160)] {
        server.size(&format!("{size} {size}"));
        says(&mut page, size, |v| {
            v["wrong"]["what"] == "size"
                && v["wrong"]["width"] == wide
                && v["wrong"]["height"] == high
                && v["width"] == 0
        })
        .await;
        assert_eq!(starts(&server), 0, "no other size can work");
    }
    // Nobody knows which one it is: all are tried, and then only seldom.
    server.size("1366x768");
    says(&mut page, "that it does not work", |v| {
        v["wrong"]["what"] == "signal" && v["wrong"]["width"] == 0
    })
    .await;
    assert!(starts(&server) >= COMMON.len() - 1);
    tokio::time::sleep(Duration::from_secs(20)).await;
    let before = starts(&server);
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert!(starts(&server) <= before + 1);
    server.size("800x600 800x600");
    shows(&mut page, COMMON[3]).await;
}

#[tokio::test]
async fn nothing_starts_again_while_nobody_watches() {
    let server = Server::start();
    let owner = server.owner().await;
    server.size("800x600");
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(starts(&server), 0);
    let mut page = owner.page().await;
    ask(&mut page, json!({ "type": "direct" })).await;
    shows(&mut page, COMMON[3]).await;
}
