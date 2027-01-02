//! Who may use the keyboard, the mouse and the power buttons, and that nothing stays down.

mod common;

use std::time::{Duration, Instant};

use common::{Server, a_moment, ask, eventually, has_control, hears, lines, other, signal};
use futures_util::{SinkExt, StreamExt};
use gluur_client::{Page, text};
use gluur_core::random::Random;
use hyper::StatusCode;
use rustix::process::Signal;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

async fn key(page: &mut Page, key: u8) {
    let m = vec![1, 0, key, 0, 0, 0, 0, 0];
    let _ = page.send(Message::binary(m)).await;
}

fn released(server: &Server) {
    eventually("everything is released", || {
        server.record().ends_with("release\n").then_some(())
    });
}

/// A page sends a pasted text all at once.
#[tokio::test]
async fn a_long_text_arrives_complete() {
    let server = Server::start();
    let mut page = server.owner().await.page().await;
    has_control(&mut page).await;
    let mut wanted = String::new();
    for i in 0..2000 {
        let k = 4 + (i % 26) as u8;
        key(&mut page, k).await;
        key(&mut page, 0).await;
        wanted += &format!("keyboard 00 {k:02x}\nkeyboard 00\n");
    }
    eventually("the end of the text", || {
        (server.record().len() >= wanted.len()).then_some(())
    });
    assert!(server.record().ends_with(&wanted), "something is missing");
}

#[tokio::test]
async fn a_board_in_the_supply_appears_by_itself() {
    let server = Server::start();
    let mut page = server.owner().await.page().await;
    hears(&mut page, "no board", |v| v["supply"].is_null()).await;
    server.supply("02");
    hears(&mut page, "the board", |v| {
        v["supply"] == json!({ "on": false, "volts": 0, "amps": 0, "watts": 0, "after": "same" })
    })
    .await;
    ask(&mut page, json!({ "type": "supply", "on": true })).await;
    hears(&mut page, "on", |v| {
        v["supply"]["on"] == true && v["supply"]["volts"] == 12_034
    })
    .await;
    // Too early after the last one: refused, and not done later either.
    ask(&mut page, json!({ "type": "supply", "on": false })).await;
    ask(&mut page, json!({ "type": "cut", "after": "on" })).await;
    hears(&mut page, "after a power cut", |v| {
        v["supply"]["after"] == "on" && v["supply"]["on"] == true
    })
    .await;
    tokio::time::sleep(Duration::from_millis(2100)).await;
    ask(&mut page, json!({ "type": "supply", "on": false })).await;
    hears(&mut page, "off", |v| v["supply"]["on"] == false).await;
    server.supply("");
    hears(&mut page, "no board", |v| v["supply"].is_null()).await;
}

#[tokio::test]
async fn the_power_button_works_and_the_page_hears_it() {
    let server = Server::start();
    let c = server.owner().await;
    let mut page = c.page().await;
    let mut watcher = c.page().await;
    assert_eq!(text(&mut watcher, "signal").await["width"], 1280);
    let free = |v: &Value| v["power"]["pressing"].is_null() && v["power"]["waiting"] == false;
    hears(&mut page, "on", |v| {
        free(v) && v["power"]["computer"] == "on"
    })
    .await;

    ask(&mut page, json!({ "type": "press", "press": "short" })).await;
    hears(&mut page, "the press", |v| {
        v["power"]["pressing"] == "short"
    })
    .await;
    hears(&mut page, "off", |v| {
        free(v) && v["power"]["computer"] == "off"
    })
    .await;
    assert_eq!(text(&mut watcher, "signal").await["width"], 0);

    ask(&mut page, json!({ "type": "press", "press": "short" })).await;
    hears(&mut page, "on again", |v| {
        free(v) && v["power"]["computer"] == "on"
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
    // Without a login there is no connection at all. With a wrong one, a page only hears that it has to log in.
    let mut nobody = server.client();
    let r = nobody.live(Some(&c.origin())).await;
    assert_eq!(r.err(), Some(StatusCode::UNAUTHORIZED));
    for cookie in ["0".repeat(64), "x".into()] {
        nobody.cookie = Some(cookie);
        let mut r = nobody.page().await;
        key(&mut r, 9).await;
        let first = tokio::time::timeout(Duration::from_secs(5), r.next()).await;
        // Nothing comes before that, and nothing after.
        assert!(
            matches!(first, Ok(Some(Ok(Message::Close(Some(c))))) if u16::from(c.code) == 4001)
        );
        assert!(!matches!(r.next().await, Some(Ok(_))));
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

/// More than fits into all queues between the page and an input role that hangs.
async fn flood(page: &mut Page) {
    for i in 0..60_000u32 {
        let m = vec![2, 1, i as u8, (i >> 8) as u8 & 0x7f, 0, 0, 0];
        page.feed(Message::binary(m)).await.unwrap();
    }
    page.flush().await.unwrap();
}

/// It once was enough that the queue was full for a moment, and the keyboard was dead until the next restart.
#[tokio::test]
async fn an_input_role_that_hangs_for_a_while_works_again() {
    let server = Server::start();
    let mut page = server.owner().await.page().await;
    has_control(&mut page).await;
    signal(&server, "input", Signal::STOP);
    flood(&mut page).await;
    hears(&mut page, "something was lost", |v| v["ready"] == false).await;
    // The server has read all of it. On a busy computer the rest would come after the release.
    page.send(Message::Ping("read".into())).await.unwrap();
    let read = async { while !matches!(page.next().await, Some(Ok(Message::Pong(_)))) {} };
    tokio::time::timeout(Duration::from_secs(20), read)
        .await
        .unwrap();
    // The page knows that this one does not count.
    key(&mut page, 4).await;
    a_moment().await;
    signal(&server, "input", Signal::CONT);
    has_control(&mut page).await;
    key(&mut page, 9).await;
    eventually("keys work again", || {
        (server.typed().last()? == "keyboard 00 09").then_some(())
    });
    let typed = server.typed();
    assert!(
        typed.len() < 60_000,
        "nothing was lost, so this shows nothing"
    );
    assert!(!typed.contains(&"keyboard 00 04".to_owned()));
    // What was held when the queue was full does not stay down.
    assert!(server.record().contains("\nrelease\nkeyboard 00 09\n"));
}

/// With a hole in it, a text could mean anything.
#[tokio::test]
async fn a_text_that_does_not_fit_has_no_hole() {
    let server = Server::start();
    let mut page = server.owner().await.page().await;
    has_control(&mut page).await;
    signal(&server, "input", Signal::STOP);
    let mut sent = Vec::new();
    for i in 0..30_100u32 {
        if i == 30_000 {
            a_moment().await;
            signal(&server, "input", Signal::CONT);
        }
        let k = 4 + (i % 89) as u8;
        key(&mut page, k).await;
        key(&mut page, 0).await;
        sent.extend([format!("keyboard 00 {k:02x}"), "keyboard 00".to_owned()]);
        if i > 30_000 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
    a_moment().await;
    a_moment().await;
    let typed = server.typed();
    assert!((1..sent.len()).contains(&typed.len()));
    let hole = typed.iter().zip(&sent).position(|(a, b)| a != b);
    assert_eq!(hole, None, "of {}", typed.len());
    released(&server);
}

/// The end of a key press can be among what is lost with the old process.
#[tokio::test]
async fn an_input_role_that_is_replaced_while_keys_come_leaves_nothing_down() {
    let server = Server::start();
    let mut page = server.owner().await.page().await;
    has_control(&mut page).await;
    key(&mut page, 4).await;
    eventually("the key is down", || {
        (server.typed().len() == 1).then_some(())
    });
    signal(&server, "input", Signal::STOP);
    flood(&mut page).await;
    key(&mut page, 0).await;
    let old = signal(&server, "input", Signal::KILL);
    // Keys come at each moment of the change, and the last one is let go before the new process is there.
    while server.role("input").is_none_or(|new| new == old) {
        key(&mut page, 5).await;
        key(&mut page, 0).await;
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    eventually("the new one", || {
        server.record().starts_with("release\n").then_some(())
    });
    a_moment().await;
    assert!(
        server.typed().iter().all(|l| l.starts_with("keyboard 00")),
        "old input"
    );
    assert_ne!(
        server.typed().last().map(String::as_str),
        Some("keyboard 00 05")
    );
    has_control(&mut page).await;
    key(&mut page, 6).await;
    eventually("keys work again", || {
        (server.typed().last()? == "keyboard 00 06").then_some(())
    });
}

/// Keys and mouse can wait long in the connection. What the page sent before it knew of the new process is not for that one.
#[tokio::test]
async fn a_new_input_role_gets_nothing_that_was_meant_for_the_old_one() {
    let server = Server::start();
    let mut page = server.owner().await.page().await;
    has_control(&mut page).await;
    let old = signal(&server, "input", Signal::KILL);
    eventually("the new one", || {
        let new = server.role("input").is_some_and(|new| new != old);
        (new && server.record().starts_with("release\n")).then_some(())
    });
    a_moment().await;
    // The page has not read anything since.
    key(&mut page, 4).await;
    let mouse = Message::binary(vec![2, 1, 9, 9, 9, 9, 0]);
    page.send(mouse).await.unwrap();
    ask(&mut page, json!({ "type": "press", "press": "short" })).await;
    // An answer for the old one is not enough.
    ask(&mut page, json!({ "type": "heard", "role": 1 })).await;
    key(&mut page, 5).await;
    a_moment().await;
    assert_eq!(server.typed(), Vec::<String>::new());
    assert!(!server.power().contains(&"power down".to_owned()));
    has_control(&mut page).await;
    key(&mut page, 6).await;
    eventually("keys work again", || {
        (server.typed() == ["keyboard 00 06"]).then_some(())
    });
}

/// A page of an older version is still open after an update. It does not answer, so it has to connect again, and then it works.
#[tokio::test]
async fn an_old_page_connects_again_and_is_not_dead_for_ever() {
    let server = Server::start();
    let c = server.owner().await;
    let mut page = c.page().await;
    has_control(&mut page).await;
    signal(&server, "input", Signal::KILL);
    let end = async {
        let mut last = Value::Null;
        while let Some(Ok(m)) = page.next().await {
            match m {
                Message::Text(t) => {
                    let v: Value = serde_json::from_str(&t).unwrap();
                    if v["type"] == "control" {
                        last = v;
                    }
                }
                // For this code an old page connects again too.
                Message::Close(Some(c)) => return (last, u16::from(c.code)),
                _ => {}
            }
        }
        (last, 0)
    };
    let end = tokio::time::timeout(Duration::from_secs(20), end).await;
    let (last, code) = end.unwrap();
    // Until then the page says that keyboard and mouse do not work.
    assert_eq!((&last["ready"], code), (&json!(false), 4003), "{last}");

    let mut page = c.page().await;
    ask(&mut page, json!({ "type": "resume" })).await;
    a_moment().await;
    key(&mut page, 6).await;
    eventually("keys work again", || {
        (server.typed() == ["keyboard 00 06"]).then_some(())
    });
    // It never answers, and stays.
    let ends = async {
        while let Some(Ok(m)) = page.next().await {
            if matches!(m, Message::Close(_)) {
                break;
            }
        }
    };
    let ends = tokio::time::timeout(Duration::from_secs(12), ends).await;
    assert!(ends.is_err());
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
        "\"insert\"",
        "\"eject\"",
        "\"name\"",
        "\"a.iso\"",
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

#[tokio::test]
async fn the_mouse_moves_a_little_while_nobody_uses_it() {
    let server = Server::start();
    let mut c = server.owner().await;
    assert_eq!(
        c.call("GET", "/api/mouse", None).await.1,
        json!({ "wiggle": false })
    );
    let on = Some(json!({ "wiggle": true }));
    assert_eq!(c.call("POST", "/api/mouse", on).await.0, StatusCode::OK);
    assert_eq!(
        c.call("GET", "/api/mouse", None).await.1,
        json!({ "wiggle": true })
    );
    let file = std::fs::read_to_string(server.dir.0.join("web/mouse-wiggle"));
    assert_eq!(file.unwrap(), "on\n");
    // No page is open.
    let end = Instant::now() + Duration::from_secs(40);
    while !server.record().ends_with("move 00 1 0 0\n") {
        assert!(Instant::now() < end, "the mouse did not move");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}
