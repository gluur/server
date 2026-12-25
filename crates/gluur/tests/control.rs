//! Who may use the keyboard, the mouse and the power buttons, and that nothing stays down.

mod common;

use std::time::{Duration, Instant};

use common::{PASSWORD, Server, eventually, lines};
use futures_util::{SinkExt, StreamExt};
use gluur_client::{Client, Page, text};
use gluur_core::random::Random;
use hyper::StatusCode;
use rustix::process::{Pid, Signal, kill_process};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

/// Sends without looking whether the other side is still there.
async fn ask(page: &mut Page, m: Value) {
    let _ = page.send(Message::text(m.to_string())).await;
}

async fn key(page: &mut Page, key: u8) {
    let m = vec![1, 0, key, 0, 0, 0, 0, 0];
    let _ = page.send(Message::binary(m)).await;
}

/// Waits until the page hears this about control and power.
async fn hears(page: &mut Page, what: &str, f: impl Fn(&Value) -> bool) -> Value {
    let end = Instant::now() + Duration::from_secs(15);
    loop {
        let v = text(page, "control").await;
        if f(&v) {
            return v;
        }
        assert!(Instant::now() < end, "not heard: {what}; last: {v}");
    }
}

async fn has_control(page: &mut Page) {
    hears(page, "control", |v| v["mine"] == true && v["ready"] == true).await;
}

async fn other(server: &Server) -> Client {
    let mut c = server.client();
    assert_eq!(c.login(PASSWORD).await.0, StatusCode::OK);
    c
}

fn signal(server: &Server, role: &str, signal: Signal) -> u32 {
    let pid = server.role(role).unwrap();
    kill_process(Pid::from_raw(pid as i32).unwrap(), signal).unwrap();
    pid
}

fn released(server: &Server) {
    eventually("everything is released", || {
        server.record().ends_with("release\n").then_some(())
    });
}

/// Long enough for everything that is on its way.
async fn a_moment() {
    tokio::time::sleep(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn the_power_button_works_and_the_page_hears_it() {
    let server = Server::start();
    let c = server.owner().await;
    let mut page = c.page().await;
    let mut watcher = c.page().await;
    assert_eq!(text(&mut watcher, "signal").await["width"], 1280);
    let free = |v: &Value| v["power"]["pressing"].is_null() && v["power"]["waiting"] == false;
    hears(&mut page, "on", |v| free(v) && v["power"]["on"] == true).await;

    ask(&mut page, json!({ "type": "press", "press": "short" })).await;
    hears(&mut page, "the press", |v| {
        v["power"]["pressing"] == "short"
    })
    .await;
    hears(&mut page, "off", |v| free(v) && v["power"]["on"] == false).await;
    assert_eq!(text(&mut watcher, "signal").await["width"], 0);

    ask(&mut page, json!({ "type": "press", "press": "short" })).await;
    hears(&mut page, "on again", |v| {
        free(v) && v["power"]["on"] == true
    })
    .await;

    // A long press goes on when its page is gone.
    ask(&mut page, json!({ "type": "press", "press": "long" })).await;
    hears(&mut page, "the press", |v| v["power"]["pressing"] == "long").await;
    let start = Instant::now();
    drop(page);
    let all = [
        "power up",
        "reset up",
        "power down",
        "power up",
        "power down",
        "power up",
        "power down",
        "power up",
    ];
    eventually("the long press ends", || {
        (server.power() == all).then_some(())
    });
    let time = start.elapsed().as_secs_f64();
    assert!((5.0..7.0).contains(&time), "{time} s");
}

#[tokio::test]
async fn many_presses_at_once_are_one() {
    let server = Server::start();
    let mut page = server.owner().await.page().await;
    has_control(&mut page).await;
    for _ in 0..200 {
        ask(&mut page, json!({ "type": "press", "press": "reset" })).await;
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(
        server.power(),
        ["power up", "reset up", "reset down", "reset up"]
    );
}

#[tokio::test]
async fn only_the_page_with_control_counts() {
    let server = Server::start();
    let mut a = server.owner().await.page().await;
    has_control(&mut a).await;
    let mut b = other(&server).await.page().await;
    hears(&mut b, "somebody else", |v| {
        v["mine"] == false && v["taken"] == true
    })
    .await;
    key(&mut b, 5).await;
    ask(&mut b, json!({ "type": "press", "press": "reset" })).await;
    // Only for pages that lost their connection.
    ask(&mut b, json!({ "type": "resume" })).await;
    key(&mut b, 5).await;
    a_moment().await;
    key(&mut a, 4).await;
    eventually("the key of the first", || {
        (server.typed() == ["keyboard 00 04"]).then_some(())
    });

    ask(&mut b, json!({ "type": "control" })).await;
    has_control(&mut b).await;
    released(&server);
    hears(&mut a, "control is gone", |v| v["mine"] == false).await;
    key(&mut a, 6).await;
    a_moment().await;
    key(&mut b, 7).await;
    eventually("the key of the second", || {
        (server.typed() == ["keyboard 00 04", "keyboard 00 07"]).then_some(())
    });
    assert_eq!(server.power(), ["power up", "reset up"]);

    // The page with control goes; nobody gets it without asking.
    drop(b);
    released(&server);
    hears(&mut a, "nobody has it", |v| v["taken"] == false).await;
    key(&mut a, 8).await;
    a_moment().await;
    assert_eq!(server.typed().len(), 2);
}

#[tokio::test]
async fn a_page_that_comes_back_gets_control_again_but_takes_it_from_nobody() {
    let server = Server::start();
    let c = server.owner().await;
    let mut old = c.page().await;
    has_control(&mut old).await;
    // The server does not know yet that the old connection is dead.
    let mut new = c.page().await;
    ask(&mut new, json!({ "type": "resume" })).await;
    has_control(&mut new).await;

    let mut b = other(&server).await.page().await;
    ask(&mut b, json!({ "type": "control" })).await;
    has_control(&mut b).await;
    drop(new);
    let mut again = c.page().await;
    ask(&mut again, json!({ "type": "resume" })).await;
    key(&mut again, 4).await;
    a_moment().await;
    assert_eq!(server.typed(), Vec::<String>::new());
}

#[tokio::test]
async fn an_ended_login_sends_nothing_more() {
    let server = Server::start();
    let c = server.owner().await;
    let mut page = c.page().await;
    has_control(&mut page).await;
    // Without a login, or with a wrong one, there is no connection at all.
    let mut nobody = server.client();
    for cookie in [None, Some("0".repeat(64)), Some("x".into())] {
        nobody.cookie = cookie;
        let r = nobody.live(Some(&c.origin())).await;
        assert_eq!(r.err(), Some(StatusCode::UNAUTHORIZED));
    }
    key(&mut page, 4).await;
    eventually("the key arrives", || {
        (server.typed().len() == 1).then_some(())
    });
    let (status, _) = c.clone().call("POST", "/api/logout", Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK);
    // The page itself ignores this and goes on.
    for _ in 0..50 {
        key(&mut page, 5).await;
        ask(&mut page, json!({ "type": "press", "press": "long" })).await;
    }
    a_moment().await;
    assert_eq!(server.typed(), ["keyboard 00 04"]);
    assert_eq!(server.power(), ["power up", "reset up"]);
    released(&server);
}

#[tokio::test]
async fn a_held_key_is_released_although_the_mouse_moved() {
    let server = Server::start();
    let mut page = server.owner().await.page().await;
    has_control(&mut page).await;
    let mouse = Message::binary(vec![2, 0, 1, 0, 1, 0, 0]);
    key(&mut page, 4).await;
    page.send(mouse.clone()).await.unwrap();
    eventually("both arrive", || {
        server.record().ends_with("mouse 00 1 1 0\n").then_some(())
    });
    // The network goes away without a word, and even a mouse that still moves does not count as holding the key.
    let start = Instant::now();
    while server.record().ends_with("mouse 00 1 1 0\n") {
        assert!(start.elapsed() < Duration::from_secs(6), "still held");
        page.send(mouse.clone()).await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        if server.record().contains("mouse 00 1 1 0\nrelease\n") {
            break;
        }
    }
    assert!(start.elapsed() > Duration::from_millis(2500));
}

#[tokio::test]
async fn an_input_role_that_is_killed_leaves_nothing_down() {
    let server = Server::start();
    let mut page = server.owner().await.page().await;
    has_control(&mut page).await;
    key(&mut page, 4).await;
    ask(&mut page, json!({ "type": "press", "press": "long" })).await;
    eventually("both are down", || {
        let down = server.power().last().is_some_and(|l| l == "power down");
        (down && server.typed().len() == 1).then_some(())
    });
    let killed = Instant::now();
    signal(&server, "input", Signal::KILL);
    hears(&mut page, "it is gone", |v| v["ready"] == false).await;
    has_control(&mut page).await;
    // The next process lets go at once, long before the press would have ended.
    assert!(killed.elapsed() < Duration::from_secs(4));
    let all = server.power();
    assert_eq!(all[2..], ["power down", "power up", "reset up"]);
    assert_eq!(server.record().lines().next(), Some("release"));
    key(&mut page, 5).await;
    eventually("keys work again", || {
        (server.typed() == ["keyboard 00 05"]).then_some(())
    });
}

/// It once was enough that the queue was full for a moment, and the keyboard was dead until the next restart.
#[tokio::test]
async fn an_input_role_that_hangs_for_a_while_works_again() {
    let server = Server::start();
    let mut page = server.owner().await.page().await;
    has_control(&mut page).await;
    signal(&server, "input", Signal::STOP);
    for i in 0..60_000u32 {
        let m = vec![2, 1, i as u8, (i >> 8) as u8 & 0x7f, 0, 0, 0];
        page.feed(Message::binary(m)).await.unwrap();
    }
    page.flush().await.unwrap();
    // Too much for all queues, and this one must not get lost for good.
    key(&mut page, 4).await;
    a_moment().await;
    signal(&server, "input", Signal::CONT);
    released(&server);
    a_moment().await;
    assert!(
        server.typed().len() < 60_000,
        "nothing was lost, so this shows nothing"
    );
    key(&mut page, 9).await;
    eventually("keys work again", || {
        server.record().ends_with("keyboard 00 09\n").then_some(())
    });
    assert_eq!(server.role("input").map(|_| ()), Some(()));
}

/// Somebody who is logged in sends anything but what our page sends.
#[tokio::test]
async fn random_messages_from_a_page_do_no_harm() {
    let server = Server::start();
    let c = server.owner().await;
    let mut random = Random::new(11);
    let web = server.role("web");
    let input = server.role("input");
    let words = [
        "{",
        "}",
        "\"type\"",
        ":",
        ",",
        "\"press\"",
        "\"short\"",
        "\"control\"",
        "\"resume\"",
        "\"offer\"",
        "\"sdp\"",
        "null",
        "1e999",
        "[",
        "\"\\ud800\"",
        "\"v=0\\r\\n\"",
    ];
    for n in 0..150 {
        let mut page = c.page().await;
        for _ in 0..40 {
            let m = if n % 3 == 0 {
                let count = random.below(12);
                let text: String = (0..count)
                    .map(|_| words[random.below(words.len() as u64) as usize])
                    .collect();
                Message::text(text)
            } else if n % 3 == 1 {
                Message::binary(random.bytes(64))
            } else {
                Message::binary(random.nearly(3, 8))
            };
            if page.send(m).await.is_err() {
                break;
            }
        }
        let _ = page.close(None).await;
        while let Ok(Some(Ok(_))) = tokio::time::timeout(Duration::from_secs(5), page.next()).await
        {
        }
    }
    assert_eq!((server.role("web"), server.role("input")), (web, input));
    assert_eq!(server.power(), ["power up", "reset up"]);
    for l in lines(&server.dir.0.join("sim/sim-input.log")) {
        let numbers: Vec<_> = l.split(' ').skip(1).collect();
        let fine = match l.split(' ').next() {
            Some("release") => numbers.is_empty(),
            Some("keyboard") => numbers[1..]
                .iter()
                .all(|k| u8::from_str_radix(k, 16).is_ok_and(|k| (0x04..=0xdd).contains(&k))),
            Some("mouse") => {
                numbers[1..3]
                    .iter()
                    .all(|p| p.parse::<u16>().is_ok_and(|p| p <= 32767))
                    && u8::from_str_radix(numbers[0], 16).is_ok_and(|b| b <= 0x1f)
            }
            _ => false,
        };
        assert!(fine, "{l}");
    }
    released(&server);
    let mut page = c.page().await;
    has_control(&mut page).await;
}
