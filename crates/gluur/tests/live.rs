//! The screen, the keyboard and the mouse, through all roles.

mod common;

use std::time::{Duration, Instant};

use common::{Server, eventually};
use futures_util::SinkExt;
use gluur_client::{
    Pictures, direct, direct_slowly, text, watch, watch_slowly, watch_without_room,
};
use tokio_tungstenite::tungstenite::Message;

const LIMIT: Duration = Duration::from_secs(15);

#[tokio::test]
async fn video_arrives_over_webrtc() {
    let server = Server::start();
    let c = server.owner().await;
    let mut page = c.page().await;
    let signal = text(&mut page, "signal").await;
    assert!(signal["width"].as_u64().unwrap() > 0);
    let start = Instant::now();
    let got = watch(&mut page, 60, LIMIT).await;
    assert_eq!((got.at.len(), got.breaks), (60, 0));
    assert_eq!(
        got.first,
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
    let got = watch(&mut second, 10, LIMIT).await;
    assert_eq!((got.at.len(), got.first), (10, vec![7, 8, 5]));
}

#[tokio::test]
async fn video_arrives_without_webrtc() {
    let server = Server::start();
    let c = server.owner().await;
    let mut page = c.page().await;
    let got = direct(&mut page, 40, LIMIT).await;
    assert_eq!((got.at.len(), got.first), (40, vec![7, 8, 5]));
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
        server.record().ends_with(sent).then_some(())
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
    assert_eq!(direct(&mut page, 5, LIMIT).await.at.len(), 5);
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
    let got = direct(&mut page, 20, LIMIT).await;
    assert_eq!((got.at.len(), got.first), (20, vec![7, 8, 5]));

    kill(server.role("input").unwrap());
    eventually("a new input role", || {
        (server.record() == "release\n").then_some(())
    });
    let end = Instant::now() + Duration::from_secs(10);
    while server.typed().is_empty() {
        assert!(Instant::now() < end, "input does not work again");
        page.send(Message::binary(vec![1, 0, 4, 0, 0, 0, 0, 0]))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Bytes per second. The busy screen makes about 330 000.
const SLOW: f64 = 100_000.0;

fn slow_but_live(who: &str, p: &Pictures) {
    let delays = p.delays();
    let longest = delays.last().unwrap();
    println!(
        "{who}: {} pictures, {} complete, {} breaks, longest delay {longest:?}",
        p.at.len(),
        p.complete,
        p.breaks
    );
    assert!(p.at.len() > 25, "{who}: only {} pictures", p.at.len());
    // Otherwise it was not slow at all, and this shows nothing.
    assert!(p.at.len() < 400, "{who}: {} pictures", p.at.len());
    // The largest picture alone takes 0.6 s.
    assert!(
        *longest < Duration::from_millis(2500),
        "{who}: {longest:?} late"
    );
}

fn fast(who: &str, p: &Pictures, seconds: u64) {
    let (gaps, delays) = (p.gaps(), p.delays());
    println!(
        "{who}: {} pictures, {} complete, {} breaks, longest gap {:?}, longest delay {:?}",
        p.at.len(),
        p.complete,
        p.breaks,
        gaps.last().unwrap(),
        delays.last().unwrap()
    );
    assert!(
        p.at.len() as u64 > seconds * 27,
        "{who}: only {} pictures",
        p.at.len()
    );
    assert_eq!(p.breaks, 0, "{who}");
    assert!(*delays.last().unwrap() < Duration::from_millis(300));
    // A slow viewer must not make many large pictures for everybody. One comes every 2 s, from the first moment on; one more for each of up to
    // three viewers that come; and one that has not asked for 10 s gets it at once. Without these rules it would be about 80.
    assert!(
        p.complete as u64 <= seconds / 2 + 1 + 3 + seconds / 10,
        "{who}: {} complete",
        p.complete
    );
}

#[tokio::test]
async fn a_slow_viewer_does_not_disturb_two_fast_ones() {
    let server = Server::start();
    server.screen("busy");
    let c = server.owner().await;
    let time = Duration::from_secs(20);
    let (mut a, mut b, mut s) = (c.page().await, c.page().await, c.page().await);
    let (a, b, s) = tokio::join!(
        watch(&mut a, usize::MAX, time),
        watch(&mut b, usize::MAX, time),
        watch_slowly(&mut s, usize::MAX, time, SLOW),
    );
    slow_but_live("slow", &s);
    fast("fast 1", &a, 20);
    fast("fast 2", &b, 20);
}

/// The network is fast enough on average, but has no room for all packets of a large picture.
#[tokio::test]
async fn large_pictures_get_through_a_network_without_room() {
    let server = Server::start();
    server.screen("busy");
    let c = server.owner().await;
    let (mut a, mut s) = (c.page().await, c.page().await);
    let time = Duration::from_secs(20);
    let (a, s) = tokio::join!(
        watch(&mut a, usize::MAX, time),
        watch_without_room(&mut s, usize::MAX, time, 600_000.0, 20_000.0),
    );
    println!(
        "without room: {} pictures, {} complete, {} breaks, {} of {} packets lost, longest delay {:?}",
        s.at.len(),
        s.complete,
        s.breaks,
        s.lost,
        s.packets,
        s.delays().last()
    );
    fast("fast", &a, 20);
    assert!(s.at.len() > 300, "only {} pictures", s.at.len());
    assert!(s.breaks <= 6, "{} breaks", s.breaks);
}

#[tokio::test]
async fn a_slow_viewer_without_webrtc_does_not_disturb_two_fast_ones() {
    let server = Server::start();
    server.screen("busy");
    let c = server.owner().await;
    let time = Duration::from_secs(20);
    let (mut a, mut b, mut s) = (c.page().await, c.page().await, c.page().await);
    let (a, b, s) = tokio::join!(
        watch(&mut a, usize::MAX, time),
        direct(&mut b, usize::MAX, time),
        direct_slowly(&mut s, usize::MAX, time, SLOW),
    );
    slow_but_live("slow", &s);
    fast("fast", &a, 20);
    fast("fast, direct", &b, 20);
}

#[tokio::test]
async fn the_page_hears_when_no_picture_comes() {
    let server = Server::start();
    let c = server.owner().await;
    let mut page = c.page().await;
    assert_eq!(text(&mut page, "signal").await["missing"], false);
    assert_eq!(direct(&mut page, 5, LIMIT).await.at.len(), 5);
    server.screen("stuck");
    let s = text(&mut page, "signal").await;
    assert_eq!((&s["missing"], &s["width"]), (&true.into(), &1280.into()));
    server.screen("");
    assert_eq!(text(&mut page, "signal").await["missing"], false);
    assert_eq!(direct(&mut page, 5, LIMIT).await.at.len(), 5);
}

#[tokio::test]
async fn the_page_hears_when_a_driver_does_not_answer() {
    let server = Server::start();
    let c = server.owner().await;
    let mut page = c.page().await;
    assert_eq!(text(&mut page, "signal").await["stuck"], false);
    assert_eq!(direct(&mut page, 5, LIMIT).await.at.len(), 5);
    server.screen("hangs");
    while text(&mut page, "signal").await["stuck"] != true {}
    server
        .output
        .wait("start: a video driver does not answer. The device must restart");
    // A page that comes later hears it too.
    let mut other = c.page().await;
    while text(&mut other, "signal").await["stuck"] != true {}
    server.screen("");
    while text(&mut page, "signal").await["stuck"] != false {}
    server.output.wait("start: the video hardware is there");
    assert_eq!(direct(&mut page, 5, LIMIT).await.at.len(), 5);
}

/// Many new connections can hold up the web role. Reports about the network then wait in its own socket, and that must not count as a slow network.
#[tokio::test]
async fn pauses_of_the_server_do_not_look_like_a_slow_network() {
    use rustix::process::{Pid, Signal, kill_process};
    let server = Server::start();
    server.screen("busy");
    let c = server.owner().await;
    let mut page = c.page().await;
    let web = Pid::from_raw(server.role("web").unwrap() as i32).unwrap();
    let pauses = async {
        tokio::time::sleep(Duration::from_secs(2)).await;
        for _ in 0..8 {
            kill_process(web, Signal::STOP).unwrap();
            tokio::time::sleep(Duration::from_millis(450)).await;
            kill_process(web, Signal::CONT).unwrap();
            // Not in step with the reports, which come once per second.
            tokio::time::sleep(Duration::from_millis(1700)).await;
        }
    };
    let time = Duration::from_secs(20);
    let ((), p) = tokio::join!(pauses, watch(&mut page, usize::MAX, time));
    drop(page);
    let said = server.output.wait("web: a viewer ended;");
    println!(
        "{} pictures, longest gap {:?};{said}",
        p.at.len(),
        p.gaps().last().unwrap()
    );
    assert_eq!(p.breaks, 0);
    assert!(
        said.ends_with("pictures skipped for a slow network: 0"),
        "{said}"
    );
}

/// After skipped pictures the next complete one comes as soon as the network has room, and not only when the last one is 2 s old.
#[tokio::test]
async fn a_slow_viewer_alone_does_not_wait_for_others() {
    let server = Server::start();
    server.screen("busy");
    let c = server.owner().await;
    let mut page = c.page().await;
    let p = watch_slowly(&mut page, usize::MAX, Duration::from_secs(20), 2.0 * SLOW).await;
    slow_but_live("alone", &p);
    let longest = *p.gaps().last().unwrap();
    println!("alone: longest gap {longest:?}");
    // The complete picture alone takes 0.3 s.
    assert!(longest < Duration::from_millis(1200), "{longest:?}");
}
