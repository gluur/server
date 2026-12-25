//! The screen, the keyboard and the mouse, through all roles.

mod common;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{Server, eventually};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use str0m::change::SdpAnswer;
use str0m::media::{Direction, MediaKind};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, Input, Output, Rtc};
use tokio::net::UdpSocket;
use tokio_tungstenite::tungstenite::Message;

/// The types of the parts of an H.264 picture.
fn parts(data: &[u8]) -> Vec<u8> {
    let starts = data
        .windows(4)
        .enumerate()
        .filter(|(_, w)| w == &[0, 0, 0, 1]);
    starts
        .filter_map(|(i, _)| data.get(i + 4))
        .map(|b| b & 0x1f)
        .collect()
}

async fn text(page: &mut common::Page, kind: &str) -> Value {
    loop {
        let m = tokio::time::timeout(Duration::from_secs(10), page.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if let Message::Text(t) = m {
            let v: Value = serde_json::from_str(&t).unwrap();
            if v["type"] == kind {
                return v;
            }
        }
    }
}

/// Watches like a browser until `enough` pictures arrived.
async fn watch(page: &mut common::Page, enough: usize) -> Vec<Vec<u8>> {
    let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let me: SocketAddr = udp.local_addr().unwrap();
    let mut rtc = Rtc::builder()
        .set_crypto_provider(Arc::new(gluur_rtc::crypto::software_provider()))
        .build(Instant::now());
    rtc.add_local_candidate(Candidate::host(me, "udp").unwrap());
    let mut change = rtc.sdp_api();
    change.add_media(MediaKind::Video, Direction::RecvOnly, None, None, None);
    let (offer, pending) = change.apply().unwrap();
    page.send(Message::text(
        json!({ "type": "offer", "sdp": offer.to_sdp_string() }).to_string(),
    ))
    .await
    .unwrap();
    let answer = text(page, "answer").await;
    let answer = SdpAnswer::from_sdp_string(answer["sdp"].as_str().unwrap()).unwrap();
    rtc.sdp_api().accept_answer(pending, answer).unwrap();

    let mut got = Vec::new();
    let end = Instant::now() + Duration::from_secs(15);
    let mut buf = vec![0; 2000];
    while got.len() < enough {
        assert!(
            Instant::now() < end,
            "only {} of {enough} pictures arrived",
            got.len()
        );
        let next = loop {
            match rtc.poll_output().unwrap() {
                Output::Timeout(t) => break t,
                Output::Transmit(t) => {
                    udp.send_to(&t.contents, t.destination).await.unwrap();
                }
                Output::Event(Event::MediaData(d)) => got.push(d.data.to_vec()),
                Output::Event(_) => {}
            }
        };
        let wait = next
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(50));
        match tokio::time::timeout(wait, udp.recv_from(&mut buf)).await {
            Ok(r) => {
                let (n, from) = r.unwrap();
                let r = Receive::new(Protocol::Udp, from, me, &buf[..n]).unwrap();
                rtc.handle_input(Input::Receive(Instant::now(), r)).unwrap();
            }
            Err(_) => rtc.handle_input(Input::Timeout(Instant::now())).unwrap(),
        }
    }
    got
}

/// Asks for the pictures without WebRTC.
async fn direct(page: &mut common::Page, enough: usize) -> Vec<Vec<u8>> {
    page.send(Message::text(r#"{"type":"direct"}"#))
        .await
        .unwrap();
    let mut got = Vec::new();
    let mut last = 0;
    while got.len() < enough {
        let m = tokio::time::timeout(Duration::from_secs(10), page.next())
            .await
            .expect("no pictures");
        if let Message::Binary(b) = m.unwrap().unwrap() {
            assert_eq!(
                b[0] == 1,
                parts(&b[9..]).contains(&5),
                "the mark for complete pictures is wrong"
            );
            let time = u64::from_le_bytes(b[1..9].try_into().unwrap());
            assert!(time > last, "time must move on");
            last = time;
            got.push(b[9..].to_vec());
        }
    }
    got
}

#[tokio::test]
async fn video_arrives_over_webrtc() {
    let server = Server::start();
    let c = server.owner().await;
    let mut page = c.page().await;
    let signal = text(&mut page, "signal").await;
    assert!(signal["width"].as_u64().unwrap() > 0);
    let start = Instant::now();
    let got = watch(&mut page, 60).await;
    assert_eq!(
        parts(&got[0]),
        [7, 8, 5],
        "it must begin with a complete picture"
    );
    assert!(
        start.elapsed() < Duration::from_secs(6),
        "60 pictures took {:?}",
        start.elapsed()
    );

    // A second page joins while the first is still open, and gets its own complete picture.
    let mut second = c.page().await;
    assert_eq!(parts(&watch(&mut second, 10).await[0]), [7, 8, 5]);
}

#[tokio::test]
async fn video_arrives_without_webrtc() {
    let server = Server::start();
    let c = server.owner().await;
    let mut page = c.page().await;
    let got = direct(&mut page, 40).await;
    assert_eq!(parts(&got[0]), [7, 8, 5]);
}

#[tokio::test]
async fn keys_and_mouse_reach_the_computer_and_are_released() {
    let server = Server::start();
    let c = server.owner().await;
    let mut page = c.page().await;
    text(&mut page, "signal").await;
    for m in [
        vec![1, 2, 4, 0, 0, 0, 0, 0],
        vec![1, 0, 0, 0, 0, 0, 0, 0],
        vec![2, 1, 0x10, 0x27, 0xff, 0x7f, 0xff],
        vec![1, 5, 0x4c, 0, 0, 0, 0, 0],
    ] {
        page.send(Message::binary(m)).await.unwrap();
    }
    let sent = "keyboard 02 04\nkeyboard 00\nmouse 01 10000 32767 -1\nkeyboard 05 4c\n";
    eventually("all input arrives", || {
        (server.record() == sent).then_some(())
    });

    // The network of the browser goes away without a word, with keys still down.
    eventually("held keys are released", || {
        server.record().ends_with("4c\nrelease\n").then_some(())
    });

    page.send(Message::binary(vec![1, 0, 4, 0, 0, 0, 0, 0]))
        .await
        .unwrap();
    eventually("the key arrives", || {
        server.record().ends_with("keyboard 00 04\n").then_some(())
    });
    drop(page);
    eventually("closing the page releases", || {
        server.record().ends_with("04\nrelease\n").then_some(())
    });
}

#[tokio::test]
async fn a_role_that_stops_comes_back() {
    let server = Server::start();
    let c = server.owner().await;
    let mut page = c.page().await;
    direct(&mut page, 5).await;
    let kill = |pid: u32| {
        let pid = rustix::process::Pid::from_raw(pid as i32).unwrap();
        rustix::process::kill_process(pid, rustix::process::Signal::KILL).unwrap();
    };
    let old = server.role("video").unwrap();
    kill(old);
    assert_eq!(
        text(&mut page, "signal").await["width"],
        0,
        "the page must hear that the screen is gone"
    );
    eventually("a new video role", || {
        server.role("video").filter(|p| *p != old)
    });
    assert_eq!(parts(&direct(&mut page, 20).await[0]), [7, 8, 5]);

    kill(server.role("input").unwrap());
    eventually("a new input role", || {
        server.record().is_empty().then_some(())
    });
    let end = Instant::now() + Duration::from_secs(10);
    while server.record().is_empty() {
        assert!(Instant::now() < end, "input does not work again");
        page.send(Message::binary(vec![3])).await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}
