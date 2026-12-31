//! The settings for the clock, with a program that stands for the system.

mod common;
#[path = "common/device.rs"]
mod device;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::time::{SystemTime, UNIX_EPOCH};

use common::{PASSWORD, Server, eventually};
use device::Device;
use gluur_client::Client;
use hyper::StatusCode;
use serde_json::{Value, json};

async fn time(c: &mut Client) -> Value {
    let (status, v) = c.call("GET", "/api/time", None).await;
    assert_eq!(status, StatusCode::OK);
    v
}

async fn choose(c: &mut Client, automatic: bool, servers: &[&str]) -> (StatusCode, Value) {
    let b = json!({ "automatic": automatic, "servers": servers });
    c.call("POST", "/api/time", Some(b)).await
}

fn system_says(d: &Device, text: &str) {
    let new = d.path("gluur-time.new");
    fs::write(&new, text).unwrap();
    fs::rename(new, d.path("gluur-time")).unwrap();
}

async fn shows(c: &mut Client, state: &Value) -> Value {
    for _ in 0..100 {
        let now = time(c).await;
        if now["state"] == *state {
            return now;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("not {state}: {}", time(c).await);
}

#[tokio::test]
async fn a_system_that_says_nothing_shows_only_the_clock() {
    // One without the options, and an older one with them.
    let plain = Server::start();
    let device = Device::new();
    for server in [&plain, &device.server] {
        let mut c = server.owner().await;
        let now = time(&mut c).await;
        assert_eq!(
            (&now["possible"], &now["state"]),
            (&json!(false), &Value::Null)
        );
        let here = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let apart = here.as_millis() as i64 - now["now"].as_i64().unwrap();
        assert!((0..5000).contains(&apart), "{apart}");
        assert_eq!(choose(&mut c, false, &[]).await.0, StatusCode::CONFLICT);
    }
    assert!(!device.path("system/time").exists());
}

#[tokio::test]
async fn the_system_gets_what_somebody_chose() {
    let mut d =
        Device::prepared(|dir| fs::write(dir.join("gluur-time"), "state waiting\n").unwrap());
    let mut c = d.server.owner().await;
    let now = time(&mut c).await;
    assert_eq!(
        (
            &now["possible"],
            &now["automatic"],
            &now["servers"],
            &now["state"],
            &now["checked"]
        ),
        (
            &json!(true),
            &json!(true),
            &json!(["pool.ntp.org"]),
            &json!("waiting"),
            &Value::Null
        )
    );
    assert!(!d.path("system/time").exists());

    system_says(
        &d,
        "state synced\nchecked 1798400000\noffset 0.01\nserver 192.0.2.7\n",
    );
    let now = shows(&mut c, &json!("synced")).await;
    assert_eq!(
        (&now["checked"], &now["server"]),
        (&json!(1_798_400_000), &json!("192.0.2.7"))
    );

    d.root_is(Some(PASSWORD));
    let runs = eventually("the program ran for root", || {
        let runs = d.runs();
        runs.last()
            .is_some_and(|r| r.contains("$6$"))
            .then_some(runs.len())
    });
    let r = choose(&mut c, true, &["time.example:1234", "2001:db8::1"]).await;
    assert_eq!(r.0, StatusCode::OK);
    assert_eq!(r.1["servers"], json!(["time.example:1234", "2001:db8::1"]));
    let text = "ntp on\nserver time.example:1234\nserver 2001:db8::1\n";
    assert_eq!(d.read("system/time").as_deref(), Some(text));
    let file = d.path("system/time");
    let mode = || fs::metadata(&file).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(), 0o600);
    assert_eq!(d.runs().len(), runs + 1);
    // Somebody changed the file by hand. The system refuses it like this, so storing the same again makes it right.
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    let r = choose(&mut c, true, &["time.example:1234", "2001:db8::1"]).await;
    assert_eq!((r.0, mode()), (StatusCode::OK, 0o600));
    assert_eq!(d.read("system/time").as_deref(), Some(text));
    // Who did it is in the log, and not what it was.
    d.server
        .output
        .wait("start: the settings for the clock are new");
    assert!(!d.server.output.text().contains("time.example"));

    for bad in [
        &["-x"][..],
        &["a b"],
        &["a\nntp off"],
        &[""],
        &["http://a"],
        &["a:b"],
        &["keyno:1:x"],
        &["good.example", "a:0"],
        &["a", "b", "c", "d", "e"],
    ] {
        let r = choose(&mut c, true, bad).await;
        assert_eq!(
            (r.0, &r.1["error"]),
            (StatusCode::UNPROCESSABLE_ENTITY, &json!("time-server")),
            "{bad:?}"
        );
    }
    assert_eq!(d.read("system/time").as_deref(), Some(text));

    assert_eq!(
        choose(&mut c, false, &["pool.ntp.org"]).await.0,
        StatusCode::OK
    );
    assert_eq!(d.read("system/time").as_deref(), Some("ntp off\n"));
    system_says(&d, "state off\n");
    shows(&mut c, &json!("off")).await;

    // It is there after a restart, and a damaged file is the default.
    d.restart();
    let mut c = common::other(&d.server).await;
    assert_eq!(time(&mut c).await["automatic"], false);
    fs::write(d.path("system/time"), "ntp off\nserver $(x)\n").unwrap();
    d.restart();
    let mut c = common::other(&d.server).await;
    let now = time(&mut c).await;
    assert_eq!(
        (&now["automatic"], &now["servers"]),
        (&json!(true), &json!(["pool.ntp.org"]))
    );

    // The system is gone, or never knew this.
    fs::remove_file(d.path("gluur-time")).unwrap();
    shows(&mut c, &Value::Null).await;
}

#[tokio::test]
async fn the_page_hears_that_the_system_did_not_take_it() {
    let d = Device::prepared(|dir| fs::write(dir.join("gluur-time"), "state waiting\n").unwrap());
    let mut c = d.server.owner().await;
    eventually("the program ran for root", || {
        d.runs()
            .last()
            .is_some_and(|r| r.contains("$6$"))
            .then_some(())
    });
    d.mode("fail");
    let r = choose(&mut c, false, &[]).await;
    assert_eq!(
        (r.0, &r.1["error"]),
        (StatusCode::BAD_GATEWAY, &json!("system"))
    );
    d.mode("");
    assert_eq!(choose(&mut c, true, &[]).await.0, StatusCode::OK);
}

#[tokio::test]
async fn the_router_is_asked_unless_somebody_says_no() {
    let d = Device::prepared(|dir| fs::write(dir.join("gluur-time"), "state waiting\n").unwrap());
    let mut c = d.server.owner().await;
    assert_eq!(time(&mut c).await["dhcp"], true);
    let b = json!({ "automatic": true, "servers": [], "dhcp": false });
    let r = c.call("POST", "/api/time", Some(b)).await;
    assert_eq!((r.0, &r.1["dhcp"]), (StatusCode::OK, &json!(false)));
    // The other file keeps its form.
    assert_eq!(d.read("system/time").as_deref(), Some("ntp on\n"));
    assert_eq!(d.read("system/time-dhcp").as_deref(), Some("off\n"));
    // Who says nothing about it changes nothing.
    assert_eq!(choose(&mut c, false, &[]).await.1["dhcp"], false);
    let b = json!({ "automatic": true, "servers": [], "dhcp": true });
    assert_eq!(c.call("POST", "/api/time", Some(b)).await.1["dhcp"], true);
    assert_eq!(d.read("system/time-dhcp").as_deref(), Some("on\n"));
}

/// As after an update from a version that did not know the file for this.
#[tokio::test]
async fn servers_that_somebody_chose_earlier_stay_the_only_ones() {
    for (text, dhcp) in [
        ("ntp on\nserver ntp.example.org\n", false),
        ("ntp on\n", true),
    ] {
        let d = Device::prepared(|dir| {
            fs::write(dir.join("gluur-time"), "state waiting\n").unwrap();
            fs::create_dir_all(dir.join("system")).unwrap();
            fs::write(dir.join("system/time"), text).unwrap();
        });
        let mut c = d.server.owner().await;
        assert_eq!(time(&mut c).await["dhcp"], dhcp, "{text}");
    }
}

/// Logs in as the page does, from a computer whose clock is so many seconds later.
async fn log_in(server: &Server, later: i64) -> i64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let theirs = now.as_millis() as i64 + later * 1000;
    let c = server.client();
    let r = hyper::Request::post("/api/login")
        .header("origin", c.origin())
        .header("content-type", "application/json")
        .header("x-gluur-now", theirs.to_string());
    let body = json!({ "password": PASSWORD }).to_string();
    let r = c.send(r.body(body.into()).unwrap()).await;
    assert_eq!(r.status(), StatusCode::OK);
    theirs / 1000
}

#[tokio::test]
async fn an_administrator_brings_the_time_when_the_device_does_not_know_it() {
    let d = Device::prepared(|dir| fs::write(dir.join("gluur-time"), "state waiting\n").unwrap());
    let mut c = d.server.owner().await;
    shows(&mut c, &json!("waiting")).await;
    // Close enough.
    log_in(&d.server, 30).await;
    let theirs = log_in(&d.server, 3600).await;
    let taken: i64 = eventually("the system took the time", || d.read("clock-taken"))
        .trim()
        .parse()
        .unwrap();
    assert!(
        (theirs - 2..=theirs + 5).contains(&taken),
        "{taken} {theirs}"
    );
    let now = shows(&mut c, &json!("off")).await;
    assert_eq!(now["server"], "browser");

    // A time server set it, so it stays.
    fs::remove_file(d.path("clock-taken")).unwrap();
    system_says(&d, "state synced\nserver 192.0.2.7\n");
    shows(&mut c, &json!("synced")).await;
    log_in(&d.server, 3600).await;
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    assert!(d.read("clock-taken").is_none() && d.read("system/clock").is_none());
}
