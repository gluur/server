//! A text that a page sends as a whole and the device types: complete, or with a word about where it ended.

mod common;

use std::time::{Duration, Instant};

use common::{Server, a_moment, ask, closed, eventually, has_control, hears, other, signal, user};
use futures_util::SinkExt;
use gluur_client::{Page, text};
use rustix::process::Signal;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

async fn paste(page: &mut Page, id: u32, text: &str) {
    paste_on(page, id, "us", text).await;
}

async fn paste_on(page: &mut Page, id: u32, layout: &str, text: &str) {
    let m = json!({ "type": "paste", "id": id, "layout": layout, "text": text });
    ask(page, m).await;
}

/// The keys that went down.
fn downs(server: &Server) -> Vec<String> {
    let typed = server.typed().into_iter();
    typed
        .filter(|l| l.starts_with("keyboard") && l.len() > 11)
        .collect()
}

/// How the text ended, and how many were done.
async fn end(page: &mut Page, id: u32) -> (String, u64) {
    let mut last = 0;
    loop {
        let m = text(page, "typing").await;
        assert_eq!(m["id"], id, "{m}");
        let done = m["done"].as_u64().unwrap();
        assert!(done >= last && done <= m["all"].as_u64().unwrap(), "{m}");
        last = done;
        if let Some(end) = m["end"].as_str() {
            return (end.into(), done);
        }
    }
}

/// Waits until some of it is typed.
async fn begins(page: &mut Page) {
    while text(page, "typing").await["done"] == 0 {}
}

/// Nothing comes any more, and nothing is down.
async fn is_quiet(server: &Server) -> usize {
    // The page can hear of the end before the last line is in the record.
    tokio::time::sleep(Duration::from_millis(100)).await;
    let count = downs(server).len();
    a_moment().await;
    assert_eq!(downs(server).len(), count, "it goes on");
    let record = server.record();
    let last = record.lines().rfind(|l| !l.starts_with("mouse"));
    assert!(matches!(last, Some("release" | "keyboard 00")), "{last:?}");
    count
}

#[tokio::test]
async fn a_text_arrives_complete_and_the_page_hears_how_far_it_is() {
    let server = Server::start();
    let mut page = server.owner().await.page().await;
    has_control(&mut page).await;
    paste(&mut page, 7, "Hi, 5%\n\t").await;
    assert_eq!(end(&mut page, 7).await, ("done".into(), 8));
    let keys = [
        "02 0b", "00 0c", "00 36", "00 2c", "00 22", "02 22", "00 28", "00 2b",
    ];
    let keys = keys.map(|k| format!("keyboard {k}"));
    assert_eq!(downs(&server), keys);
    // Each key goes up again before the next one.
    let typed = server.typed();
    assert!(typed.iter().skip(1).step_by(2).all(|l| l == "keyboard 00"));

    // The mouse may move meanwhile.
    let before = Instant::now();
    paste(&mut page, 8, &"ab".repeat(300)).await;
    let mouse = Message::binary(vec![2, 0, 1, 0, 1, 0, 0]);
    page.send(mouse).await.unwrap();
    assert_eq!(end(&mut page, 8).await, ("done".into(), 600));
    assert_eq!(downs(&server).len(), 608);
    let time = before.elapsed();
    assert!(time >= Duration::from_secs(6), "too fast: {time:?}");
    let log = server.output.text();
    assert!(log.contains("types a pasted text"));
    assert!(!log.contains("abab") && !log.contains("600"), "{log}");
}

#[tokio::test]
async fn the_keys_are_those_of_the_layout() {
    let server = Server::start();
    let mut page = server.owner().await.page().await;
    has_control(&mut page).await;
    // Characters are counted, not keys.
    paste_on(&mut page, 1, "de", "zY@\u{e9}^\u{df}").await;
    assert_eq!(end(&mut page, 1).await, ("done".into(), 6));
    let keys = [
        "00 1c", "02 1d", "40 14", "00 2e", "00 08", "00 35", "00 2c", "00 2d",
    ];
    assert_eq!(downs(&server), keys.map(|k| format!("keyboard {k}")));
    // The next text can be for another one.
    paste_on(&mut page, 2, "fr-linux", "a1~").await;
    assert_eq!(end(&mut page, 2).await, ("done".into(), 3));
    let keys = ["00 14", "02 1e", "40 1f"];
    assert_eq!(downs(&server)[8..], keys.map(|k| format!("keyboard {k}")));

    // All that two keys can give, and the pace is that of the keys.
    let before = Instant::now();
    paste_on(&mut page, 3, "de", &"\u{ea}".repeat(200)).await;
    assert_eq!(end(&mut page, 3).await, ("done".into(), 200));
    assert_eq!(downs(&server).len(), 411);
    let time = before.elapsed();
    assert!(time >= Duration::from_secs(4), "too fast: {time:?}");
}

#[tokio::test]
async fn stop_ends_it_at_once() {
    let server = Server::start();
    let mut page = server.owner().await.page().await;
    has_control(&mut page).await;
    // Nothing to stop.
    ask(&mut page, json!({ "type": "stop" })).await;
    paste(&mut page, 1, &"a".repeat(5000)).await;
    begins(&mut page).await;
    ask(&mut page, json!({ "type": "stop" })).await;
    let (why, done) = end(&mut page, 1).await;
    assert_eq!(why, "stopped");
    let count = is_quiet(&server).await as u64;
    assert!((done..=done + 4).contains(&count), "{done} {count}");

    // Stopped before it began, and the next one at once.
    paste(&mut page, 2, &"b".repeat(5000)).await;
    ask(&mut page, json!({ "type": "stop" })).await;
    paste(&mut page, 3, "c").await;
    assert_eq!(end(&mut page, 2).await.0, "stopped");
    assert_eq!(end(&mut page, 3).await, ("done".into(), 1));
    assert_eq!(downs(&server).last().unwrap(), "keyboard 00 06");

    // A key of the person ends it too, and that key arrives.
    paste(&mut page, 4, &"d".repeat(5000)).await;
    begins(&mut page).await;
    let key = |k| Message::binary(vec![1, 0, k, 0, 0, 0, 0, 0]);
    page.send(key(0x1d)).await.unwrap();
    page.send(key(0)).await.unwrap();
    assert_eq!(end(&mut page, 4).await.0, "keys");
    is_quiet(&server).await;
    assert_eq!(downs(&server).last().unwrap(), "keyboard 00 1d");
}

#[tokio::test]
async fn it_ends_when_the_page_goes_or_loses_control() {
    let server = Server::start();
    let c = server.owner().await;
    let mut page = c.page().await;
    has_control(&mut page).await;
    paste(&mut page, 1, &"a".repeat(5000)).await;
    begins(&mut page).await;
    let mut b = other(&server).await.page().await;
    ask(&mut b, json!({ "type": "control" })).await;
    has_control(&mut b).await;
    assert_eq!(end(&mut page, 1).await.0, "control");
    is_quiet(&server).await;
    // Without control nothing is typed.
    let count = downs(&server).len();
    paste(&mut page, 2, "a").await;
    assert_eq!(end(&mut page, 2).await, ("control".into(), 0));
    assert_eq!(downs(&server).len(), count);

    paste(&mut b, 1, &"b".repeat(5000)).await;
    begins(&mut b).await;
    drop(b);
    eventually("everything is released", || {
        server.record().ends_with("release\n").then_some(())
    });
    is_quiet(&server).await;

    // The login ends.
    ask(&mut page, json!({ "type": "control" })).await;
    has_control(&mut page).await;
    paste(&mut page, 3, &"c".repeat(5000)).await;
    begins(&mut page).await;
    c.clone().call("POST", "/api/logout", Some(json!({}))).await;
    assert_eq!(closed(&mut page).await, 4001);
    is_quiet(&server).await;
}

#[tokio::test]
async fn a_computer_that_does_not_listen_gets_no_text_with_a_hole() {
    let server = Server::start();
    let mut page = server.owner().await.page().await;
    has_control(&mut page).await;
    let usb = async |page: &mut Page, state: &str, says: &str| {
        server.computer(state);
        let says = says.to_owned();
        hears(page, "the cable", |v: &Value| v["usb"] == *says).await;
    };
    // The key that wakes it is none of the text.
    usb(&mut page, "nap", "asleep").await;
    paste(&mut page, 1, "ab").await;
    assert_eq!(end(&mut page, 1).await, ("done".into(), 2));
    assert_eq!(downs(&server), ["keyboard 00 04", "keyboard 00 05"]);
    usb(&mut page, "zzz", "asleep").await;
    paste(&mut page, 2, "ab").await;
    assert_eq!(end(&mut page, 2).await, ("asleep".into(), 0));
    usb(&mut page, "off", "unplugged").await;
    paste(&mut page, 3, "ab").await;
    assert_eq!(end(&mut page, 3).await, ("usb".into(), 0));
    usb(&mut page, "mum", "quiet").await;
    paste(&mut page, 6, "ab").await;
    assert_eq!(end(&mut page, 6).await, ("quiet".into(), 0));
    assert_eq!(downs(&server).len(), 2);

    usb(&mut page, "on ", "ready").await;
    paste(&mut page, 4, &"a".repeat(5000)).await;
    begins(&mut page).await;
    server.computer("off");
    assert_eq!(end(&mut page, 4).await.0, "usb");
    usb(&mut page, "on ", "ready").await;

    // The input role dies, and the rest does not go to the next one.
    paste(&mut page, 5, &"b".repeat(5000)).await;
    begins(&mut page).await;
    signal(&server, "input", Signal::KILL);
    assert_eq!(end(&mut page, 5).await.0, "lost");
    // The next one begins a new record.
    eventually("the next input role", || {
        (!server.record().contains("keyboard 00 04")).then_some(())
    });
    hears(&mut page, "it is ready", |v| v["ready"] == true).await;
    a_moment().await;
    assert_eq!(downs(&server), Vec::<String>::new());
}

#[tokio::test]
async fn only_who_may_type_and_only_what_has_a_key() {
    let server = Server::start();
    let mut c = server.owner().await;
    for bad in ["", "caf\u{e9}", "a\r\nb", &"a".repeat(10_001)] {
        let mut page = c.page().await;
        has_control(&mut page).await;
        paste(&mut page, 1, bad).await;
        assert_eq!(closed(&mut page).await, 4003);
    }
    for layout in ["", "xx", "DE"] {
        let mut page = c.page().await;
        has_control(&mut page).await;
        paste_on(&mut page, 1, layout, "a").await;
        assert_eq!(closed(&mut page).await, 4003);
    }
    // Three at once.
    let mut page = c.page().await;
    has_control(&mut page).await;
    for id in 0..3 {
        paste(&mut page, id, &"\"".repeat(10_000)).await;
    }
    assert_eq!(closed(&mut page).await, 4003);
    is_quiet(&server).await;
    let count = downs(&server).len();
    let rights = ["watch", "power", "drive", "settings"];
    let anna = user(&mut c, "Anna", &rights).await;
    for m in [
        json!({ "type": "paste", "id": 1, "layout": "us", "text": "a" }),
        json!({ "type": "stop" }),
    ] {
        let mut page = anna.page().await;
        ask(&mut page, json!({ "type": "control" })).await;
        has_control(&mut page).await;
        ask(&mut page, m).await;
        assert_eq!(closed(&mut page).await, 4003);
    }
    assert_eq!(downs(&server).len(), count);
}

const CAPS: &str = "keyboard 00 39";

/// The person presses the key, and the computer says what is on now.
async fn caps(page: &mut Page, on: bool) {
    for k in [0x39, 0] {
        let key = Message::binary(vec![1, 0, k, 0, 0, 0, 0, 0]);
        page.send(key).await.unwrap();
    }
    hears(page, "Caps Lock", |v| v["locks"]["caps"] == on).await;
}

#[tokio::test]
async fn caps_lock_is_off_for_a_text_and_on_again_afterwards() {
    let server = Server::start();
    let c = server.owner().await;
    let mut page = c.page().await;
    has_control(&mut page).await;
    let (a, b, d) = ("keyboard 00 04", "keyboard 00 05", "keyboard 00 07");
    // It was off, so nobody touches it.
    paste(&mut page, 1, "ab").await;
    assert_eq!(end(&mut page, 1).await, ("done".into(), 2));
    assert_eq!(downs(&server), [a, b]);
    caps(&mut page, true).await;
    paste(&mut page, 2, "ab").await;
    assert_eq!(end(&mut page, 2).await, ("done".into(), 2));
    // The next one comes before the computer has said that it is on again.
    paste(&mut page, 3, "a").await;
    assert_eq!(end(&mut page, 3).await, ("done".into(), 1));
    hears(&mut page, "it is on again", |v| v["locks"]["caps"] == true).await;
    let wanted = [a, b, CAPS, CAPS, a, b, CAPS, CAPS, a, CAPS];
    assert_eq!(downs(&server), wanted);

    // Stopped by the person, and by a key: that one comes after Caps Lock.
    paste(&mut page, 4, &"b".repeat(5000)).await;
    begins(&mut page).await;
    ask(&mut page, json!({ "type": "stop" })).await;
    assert_eq!(end(&mut page, 4).await.0, "stopped");
    hears(&mut page, "it is on again", |v| v["locks"]["caps"] == true).await;
    let now = downs(&server);
    assert_eq!(now[wanted.len()], CAPS);
    assert_eq!(now.last().unwrap(), CAPS);
    paste(&mut page, 5, &"b".repeat(5000)).await;
    begins(&mut page).await;
    for k in [7, 0] {
        let key = Message::binary(vec![1, 0, k, 0, 0, 0, 0, 0]);
        page.send(key).await.unwrap();
    }
    assert_eq!(end(&mut page, 5).await.0, "keys");
    hears(&mut page, "it is on again", |v| v["locks"]["caps"] == true).await;
    is_quiet(&server).await;
    let now = downs(&server);
    assert_eq!(now[now.len() - 3..], [b, CAPS, d]);

    // The person presses it in the middle. For them it was on all the time, so it goes off.
    paste(&mut page, 6, &"b".repeat(5000)).await;
    begins(&mut page).await;
    for k in [0x39, 0] {
        let key = Message::binary(vec![1, 0, k, 0, 0, 0, 0, 0]);
        page.send(key).await.unwrap();
    }
    assert_eq!(end(&mut page, 6).await.0, "keys");
    is_quiet(&server).await;
    let now = downs(&server);
    assert_eq!(now[now.len() - 3..], [b, CAPS, CAPS]);
    caps(&mut page, true).await;

    // Somebody else takes control, and then the page goes.
    let mut other = other(&server).await.page().await;
    for leaves in [false, true] {
        let p = if leaves { &mut other } else { &mut page };
        paste(p, 7, &"b".repeat(5000)).await;
        begins(p).await;
        if leaves {
            drop(other);
            break;
        }
        ask(&mut other, json!({ "type": "control" })).await;
        has_control(&mut other).await;
        assert_eq!(end(&mut page, 7).await.0, "control");
        hears(&mut other, "it is on again", |v| {
            v["locks"]["caps"] == true && v["mine"] == true
        })
        .await;
    }
    hears(&mut page, "it is on again", |v| {
        v["locks"]["caps"] == true && v["taken"] == false
    })
    .await;
    is_quiet(&server).await;
    assert_eq!(downs(&server).last().unwrap(), CAPS);
}

#[tokio::test]
async fn a_computer_that_does_not_switch_caps_lock_off_gets_no_text() {
    let server = Server::start();
    let mut page = server.owner().await.page().await;
    has_control(&mut page).await;
    caps(&mut page, true).await;
    server.lights("bad");
    for id in 1..3 {
        paste(&mut page, id, "ab").await;
        assert_eq!(end(&mut page, id).await, ("caps".into(), 0));
    }
    is_quiet(&server).await;
    assert_eq!(downs(&server), [CAPS; 3]);
    // It listens again.
    server.lights("yes");
    paste(&mut page, 3, "ab").await;
    assert_eq!(end(&mut page, 3).await, ("done".into(), 2));
    hears(&mut page, "it is on again", |v| v["locks"]["caps"] == true).await;

    // One that never says it: nobody presses a key that was not asked for.
    server.lights("no ");
    hears(&mut page, "nobody knows", |v| v["locks"].is_null()).await;
    let count = downs(&server).len();
    paste(&mut page, 4, "ab").await;
    assert_eq!(end(&mut page, 4).await, ("done".into(), 2));
    assert_eq!(
        downs(&server)[count..],
        ["keyboard 00 04", "keyboard 00 05"]
    );
}
