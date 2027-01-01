//! The screen, the keyboard and the mouse, through all roles.

mod common;

use std::time::{Duration, Instant};

use common::{Server, a_moment, ask, eventually, has_control, hears, signal};
use futures_util::SinkExt;
use gluur_client::{
    Pictures, direct, direct_slowly, text, watch, watch_slowly, watch_without_room,
};
use serde_json::json;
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
async fn one_server_takes_ipv6_and_ipv4() {
    let mut server = Server::with(&["--listen", "[::]:0"]);
    let port = server.address.port();
    server.address = ([0u16, 0, 0, 0, 0, 0, 0, 1], port).into();
    let mut c = server.owner().await;
    let mut old = c.page().await;
    c.address = ([127, 0, 0, 1], port).into();
    let mut page = c.page().await;
    // Both at the same time, because they share one socket.
    let (a, b) = tokio::join!(watch(&mut old, 40, LIMIT), watch(&mut page, 40, LIMIT));
    for got in [a, b] {
        assert_eq!((got.at.len(), got.breaks), (40, 0));
    }
    let mut page = c.page().await;
    assert_eq!(direct(&mut page, 10, LIMIT).await.at.len(), 10);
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
        // Reading also tells the server that the page knows of the new role. Older messages can come first.
        let control = tokio::time::timeout(Duration::from_millis(100), text(&mut page, "control"));
        let _ = control.await;
        page.send(Message::binary(vec![1, 0, 4, 0, 0, 0, 0, 0]))
            .await
            .unwrap();
    }
}

/// Pictures per second, measured for some seconds.
async fn speed(page: &mut gluur_client::Page) -> f64 {
    let p = direct(page, usize::MAX, Duration::from_secs(3)).await;
    p.rate()
}

/// Waits until the server says this rate.
async fn says_rate(page: &mut gluur_client::Page, fps: u64) {
    let end = Instant::now() + LIMIT;
    while text(page, "signal").await["fps"] != fps {
        assert!(Instant::now() < end, "never {fps} pictures/s");
    }
}

#[tokio::test]
async fn who_controls_can_choose_the_quality_for_all() {
    let server = Server::start();
    let c = server.owner().await;
    let mut a = c.page().await;
    hears(&mut a, "the normal quality", |v| {
        v["mine"] == true && v["quality"] == "sharp"
    })
    .await;
    let mut b = c.page().await;
    // Who only watches cannot choose.
    ask(&mut b, json!({ "type": "quality", "quality": "smooth" })).await;
    a_moment().await;
    assert!(!server.output.text().contains("chooses"));

    ask(&mut a, json!({ "type": "quality", "quality": "slow" })).await;
    for page in [&mut a, &mut b] {
        hears(page, "the choice", |v| v["quality"] == "slow").await;
        says_rate(page, 10).await;
    }
    let slow = speed(&mut b).await;
    assert!((8.0..12.0).contains(&slow), "{slow}");

    // Many changes are one or two for the encoder, and the last one wins.
    for i in 0..101 {
        let q = ["smooth", "slow"][i % 2];
        ask(&mut a, json!({ "type": "quality", "quality": q })).await;
    }
    ask(&mut a, json!({ "type": "quality", "quality": "sharp" })).await;
    says_rate(&mut a, 30).await;
    // Other tests may keep the processor busy, so this only shows that it is not the slow one.
    let sharp = speed(&mut a).await;
    assert!((12.5..33.0).contains(&sharp), "{sharp}");

    // The choice survives a new video role, and is stored.
    ask(&mut a, json!({ "type": "quality", "quality": "smooth" })).await;
    says_rate(&mut a, 60).await;
    let old = signal(&server, "video", rustix::process::Signal::KILL);
    eventually("a new video role", || {
        server.role("video").filter(|p| *p != old)
    });
    says_rate(&mut a, 60).await;
    let file = server.dir.0.join("web/quality");
    eventually("the choice is stored", || {
        (std::fs::read_to_string(&file).unwrap_or_default() == "smooth\n").then_some(())
    });
}

#[tokio::test]
async fn options_for_the_rate_leave_no_choice() {
    let server = Server::with(&["--fps", "10"]);
    let mut page = server.owner().await.page().await;
    hears(&mut page, "no choice", |v| {
        v["mine"] == true && v["quality"].is_null()
    })
    .await;
    ask(&mut page, json!({ "type": "quality", "quality": "smooth" })).await;
    a_moment().await;
    let rate = speed(&mut page).await;
    assert!((8.0..12.0).contains(&rate), "{rate}");
}

/// The choice for a slow network needs less than half of what the normal one needs, so nothing has to be skipped.
#[tokio::test]
async fn the_choice_for_a_slow_network_fits_through_one() {
    let mut skipped = Vec::new();
    for q in ["sharp", "slow"] {
        let server = Server::start();
        server.screen("busy");
        let mut page = server.owner().await.page().await;
        has_control(&mut page).await;
        ask(&mut page, json!({ "type": "quality", "quality": q })).await;
        a_moment().await;
        let p = watch_slowly(&mut page, usize::MAX, Duration::from_secs(12), 1.5 * SLOW).await;
        drop(page);
        let said = server.output.wait("web: a viewer ended;");
        println!(
            "{q}: {:.1} pictures/s, longest gap {:?};{said}",
            p.rate(),
            p.gaps().last()
        );
        skipped.push(said.rsplit(' ').next().unwrap().parse::<u32>().unwrap());
    }
    assert!(skipped[0] > 20 && skipped[1] == 0, "{skipped:?}");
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

/// The processor time that a process has used so far.
fn worked(pid: u32) -> Duration {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    // The name in brackets may have spaces in it. The times in user and in system mode are the fields 14 and 15.
    let fields = stat.rsplit_once(')').unwrap().1.split_whitespace();
    let ticks: u64 = fields
        .skip(11)
        .take(2)
        .map(|n| n.parse::<u64>().unwrap())
        .sum();
    Duration::from_millis(ticks * 1000 / rustix::param::clock_ticks_per_second())
}

/// Somebody watches, and the computer sends no picture, or one that cannot be shown. That must cost nearly no time.
#[tokio::test]
async fn watching_without_a_picture_is_no_work() {
    for (computer, size) in [("off", ""), ("on ", "3840x2160 3840x2160")] {
        let server = Server::start();
        server.computer(computer);
        if !size.is_empty() {
            server.size(size);
        }
        let mut page = server.owner().await.page().await;
        let web = server.role("web").unwrap();
        let measure = async {
            while !server.output.text().contains("web: 1 watching") {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            // After 3 s without a picture the server looks whether one should have come.
            tokio::time::sleep(Duration::from_secs(5)).await;
            let before = worked(web);
            tokio::time::sleep(Duration::from_secs(4)).await;
            worked(web) - before
        };
        // It stays connected for all this time.
        let (used, got) = tokio::join!(measure, watch(&mut page, 1, Duration::from_secs(12)));
        println!("computer {computer:?}, size {size:?}: {used:?} of 4 s");
        assert_eq!(got.at.len(), 0, "there was a picture");
        assert!(used < Duration::from_millis(800), "{used:?} of 4 s");
    }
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
