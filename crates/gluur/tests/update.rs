//! Signed updates, from the upload to the way back. The "new versions" are copies of the program under test with another number, or
//! scripts that do not work. The key is made for the test and belongs to nobody.

mod common;
#[path = "common/updates.rs"]
mod updates;

use std::time::{Duration, Instant};

use common::{PASSWORD, Server, eventually};
use gluur_client::Client;
use http_body_util::Full;
use hyper::{Request, StatusCode};
use rustix::process::Signal;
use serde_json::{Value, json};
use updates::{Device, parts, program, retiring, signed, system, update};

/// The version of the program under test.
fn this() -> String {
    gluur_update::this().to_string()
}

async fn permit(c: &mut Client) -> String {
    let (status, body) = c
        .call(
            "POST",
            "/api/update/permit",
            Some(json!({ "password": PASSWORD })),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    body["permit"].as_str().unwrap().to_owned()
}

async fn send(c: &Client, permit: &str, data: Vec<u8>) -> (StatusCode, Value) {
    let r = Request::builder()
        .method("PUT")
        .uri("/api/update")
        .header("origin", c.origin())
        .header("update-permit", permit);
    let r = c.send(r.body(Full::from(data)).unwrap()).await;
    (
        r.status(),
        serde_json::from_slice(r.body()).unwrap_or(Value::Null),
    )
}

async fn install(c: &mut Client, data: Vec<u8>) -> (StatusCode, Value) {
    let p = permit(c).await;
    send(c, &p, data).await
}

async fn info(c: &mut Client) -> Value {
    c.call("GET", "/api/update", None).await.1
}

#[tokio::test]
async fn an_update_that_somebody_uses_stays_and_there_is_a_way_back() {
    let d = Device::start("60");
    let mut c = d.server.owner().await;
    let i = info(&mut c).await;
    assert_eq!(
        i,
        json!({
            "version": this(), "before": null, "failed": null, "possible": true, "damaged": false, "board": "sim", "trial": false,
            "system": null, "system_before": null, "system_failed": null, "why": null, "system_unchosen": false,
            "test_keys": true,
            "look": { "on": false, "worked": null, "found": [] }
        })
    );
    let (status, body) = install(&mut c, update("9.0.1")).await;
    assert_eq!(
        (status, body),
        (
            StatusCode::OK,
            json!({ "version": "9.0.1", "system": false })
        )
    );

    // It runs, but is still on trial. The password is the same, and all sessions ended.
    d.runs(2);
    d.says("start: version 9.0.1, on trial", 1);
    assert_eq!(
        c.call("GET", "/api/sessions", None).await.0,
        StatusCode::UNAUTHORIZED
    );
    let mut c = d.login().await;
    let i = info(&mut c).await;
    assert_eq!((&i["before"], &i["trial"]), (&json!(this()), &json!(true)));
    assert!(!d.server.output.text().contains("works and stays"));
    let mut page = c.page().await;
    common::has_control(&mut page).await;
    d.says("start: version 9.0.1 works and stays", 1);

    // The next one, and then back, and forward again.
    assert_eq!(install(&mut c, update("9.1.0")).await.0, StatusCode::OK);
    d.runs(3);
    let mut c = d.login().await;
    drop(c.page().await);
    d.says("start: version 9.1.0 works and stays", 1);
    assert_eq!(install(&mut c, update("9.0.9")).await.1["error"], "old");
    assert_eq!(
        c.call(
            "POST",
            "/api/update/back",
            Some(json!({ "password": "wrong password" }))
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    for (n, version, before) in [(4, "9.0.1", "9.1.0"), (5, "9.1.0", "9.0.1")] {
        let (status, _) = c
            .call(
                "POST",
                "/api/update/back",
                Some(json!({ "password": PASSWORD })),
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        d.runs(n);
        c = d.login().await;
        let i = info(&mut c).await;
        assert_eq!(
            (&i["version"], &i["before"]),
            (&json!(version), &json!(before))
        );
    }
}

/// Nobody can open the page of the new version, or does not.
#[tokio::test]
async fn without_a_visit_the_old_version_comes_back() {
    let d = Device::start("4");
    let mut c = d.server.owner().await;
    assert_eq!(install(&mut c, update("9.0.1")).await.0, StatusCode::OK);
    d.runs(2);
    // A login alone does not show that the page works.
    let mut c = d.login().await;
    d.says("start: nobody used version 9.0.1 in time", 1);
    d.runs(3);
    assert_eq!(c.login(PASSWORD).await.0, StatusCode::OK);
    let i = info(&mut c).await;
    assert_eq!(
        (&i["version"], &i["failed"]),
        (&json!(this()), &json!("9.0.1"))
    );
}

#[tokio::test]
async fn versions_that_do_not_work_go_away_at_once() {
    let d = Device::start("60");
    let mut c = d.server.owner().await;
    let programs: [&[u8]; 3] = [b"#!/bin/sh\nexit 3\n", b"no program", b""];
    for (n, program) in programs.into_iter().enumerate() {
        let version = format!("9.0.{}", n + 1);
        let (status, _) = install(&mut c, signed(&version, "sim", program, 0)).await;
        assert_eq!(status, StatusCode::OK);
        d.runs(n + 2);
        c = d.login().await;
        let i = info(&mut c).await;
        assert_eq!(
            (&i["version"], &i["failed"]),
            (&json!(this()), &json!(version))
        );
    }
}

#[tokio::test]
async fn only_our_updates_with_the_password() {
    let d = Device::start("60");
    let mut c = d.server.owner().await;
    let good = update("9.0.1");
    let program = program();
    let mut changed = good.clone();
    *changed.last_mut().unwrap() ^= 1;
    for (data, word) in [
        (signed("9.0.1", "sim", program, 2), "signature"),
        (signed("9.0.1", "nanokvm-cube", program, 0), "board"),
        (signed("0.0.1", "sim", program, 0), "old"),
        (changed, "damaged"),
        (good[..good.len() / 2].to_vec(), "cut"),
        (vec![7; 3_000_000], "form"),
        (Vec::new(), "cut"),
        // This device has only one system.
        (
            system("9.0.1", "9.0.1", "sim", parts("9.0.1", program), 0),
            "no-systems",
        ),
    ] {
        let (status, body) = install(&mut c, data).await;
        assert_eq!(
            (status, &body["error"]),
            (StatusCode::CONFLICT, &json!(word))
        );
    }
    let left: Vec<_> = std::fs::read_dir(&d.versions.0).unwrap().collect();
    assert!(left.is_empty(), "{left:?}");

    // Each permit counts once, and only for its own session.
    let p = permit(&mut c).await;
    let other = d.login().await;
    for (c, p) in [(&other, &p[..]), (&c, ""), (&c, "x")] {
        assert_eq!(send(c, p, vec![0; 200]).await.0, StatusCode::FORBIDDEN);
    }
    assert_eq!(
        send(&d.server.client(), &p, vec![0; 200]).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(send(&c, &p, vec![0; 200]).await.1["error"], "form");
    assert_eq!(send(&c, &p, vec![0; 200]).await.0, StatusCode::FORBIDDEN);
    let wrong = json!({ "password": "wrong password" });
    assert_eq!(
        c.call("POST", "/api/update/permit", Some(wrong)).await.0,
        StatusCode::FORBIDDEN
    );
    let back = json!({ "password": PASSWORD });
    assert_eq!(
        c.call("POST", "/api/update/back", Some(back)).await.1["error"],
        "no-updates"
    );
    // The server ran the whole time.
    d.runs(1);
    assert_eq!(d.server.output.text().matches("web: listening").count(), 1);
}

/// Somebody took the wrong file, and sends the right one at once.
#[tokio::test]
async fn right_after_a_refused_update_the_next_one_works() {
    let d = Device::start("60");
    let mut c = d.server.owner().await;
    for _ in 0..5 {
        let two = [permit(&mut c).await, permit(&mut c).await];
        for p in &two {
            let (_, answer) = send(&c, p, vec![7; 3000]).await;
            assert_eq!(answer["error"], "form");
        }
    }
    let two = [permit(&mut c).await, permit(&mut c).await];
    assert_eq!(send(&c, &two[0], b"x".to_vec()).await.1["error"], "cut");
    let (status, _) = send(&c, &two[1], update("9.0.1")).await;
    assert_eq!(status, StatusCode::OK);
    d.runs(2);
}

/// No process of the old version may be left when the new one starts, and none at all when the launcher is killed.
#[tokio::test]
async fn nothing_is_left_running() {
    let d = Device::start("60");
    let mut c = d.server.owner().await;
    assert_eq!(install(&mut c, update("9.0.1")).await.0, StatusCode::OK);
    d.runs(2);
    let folder = d.versions.0.to_str().unwrap().to_owned();
    let ours = move || {
        let all = std::fs::read_dir("/proc").unwrap().flatten();
        let args = all.filter_map(|e| std::fs::read(e.path().join("cmdline")).ok());
        let args = args.map(|a| String::from_utf8_lossy(&a).replace('\0', " "));
        args.filter(|a| a.contains(&folder)).collect::<Vec<_>>()
    };
    // The launcher, the version, and its six roles.
    eventually("eight processes", || (ours().len() == 8).then_some(()));
    let new = ours()
        .iter()
        .filter(|a| a.contains("version=9.0.1"))
        .count();
    assert_eq!(new, 6, "{:?}", ours());
    drop(d);
    eventually("no process is left", || ours().is_empty().then_some(()));
    tokio::time::sleep(Duration::from_millis(1)).await;
}

/// A stopped input role of which the launcher is gone. `None`: it did not stay stopped.
fn a_role_that_hangs() -> Option<(Device, rustix::process::Pid)> {
    let mut d = Device::start("60");
    d.runs(1);
    let role = common::signal(&d.server, "input", Signal::STOP);
    let pid = rustix::process::Pid::from_raw(role as i32).unwrap();
    // Linux wakes the stopped processes when the launcher is gone, so stop this one again at once.
    let again = std::thread::spawn(move || {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(1) {
            let _ = rustix::process::kill_process(pid, Signal::STOP);
        }
    });
    d.server.child.kill().unwrap();
    d.server.child.wait().unwrap();
    again.join().unwrap();
    is_there(pid).then_some((d, pid))
}

fn is_there(pid: rustix::process::Pid) -> bool {
    std::path::Path::new(&format!("/proc/{}", pid.as_raw_nonzero())).exists()
}

/// Without the launcher too, nobody waits for ever for a role that hangs.
#[test]
fn a_role_that_hangs_does_not_outlive_the_server() {
    // On a busy computer it sometimes ends before it is stopped again.
    let (_d, pid) = (0..10)
        .find_map(|_| a_role_that_hangs())
        .expect("it does not hang, so this shows nothing");
    let start = Instant::now();
    while is_there(pid) {
        if start.elapsed() > Duration::from_secs(40) {
            let _ = rustix::process::kill_process(pid, Signal::KILL);
            panic!("it is still there");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[tokio::test]
async fn without_a_folder_there_are_no_updates() {
    let server = Server::start();
    let mut c = server.owner().await;
    assert_eq!(info(&mut c).await["possible"], false);
    assert_eq!(
        install(&mut c, update("9.0.1")).await.1["error"],
        "no-updates"
    );
}

/// The offline key ends the daily one. After going back that still counts, although the old version knows both.
#[tokio::test]
async fn a_retired_key_no_longer_counts_for_the_old_version_either() {
    let d = Device::start("60");
    let mut c = d.server.owner().await;
    let new = retiring("9.0.1", "sim", program(), 1, &[0]);
    assert_eq!(install(&mut c, new).await.0, StatusCode::OK);
    d.runs(2);
    let mut c = d.login().await;
    drop(c.page().await);
    d.says("start: version 9.0.1 works and stays", 1);
    let back = json!({ "password": PASSWORD });
    let (status, _) = c.call("POST", "/api/update/back", Some(back)).await;
    assert_eq!(status, StatusCode::OK);
    d.runs(3);
    let mut c = d.login().await;
    assert_eq!(info(&mut c).await["version"], this());
    let answer = install(&mut c, signed("9.0.2", "sim", program(), 0)).await;
    assert_eq!(answer.1["error"], "signature");
    let answer = install(&mut c, signed("9.0.2", "sim", program(), 1)).await;
    assert_eq!(answer.0, StatusCode::OK);
}

/// The partition for data is missing: no updates and no images, but the rest works, and the page says why.
#[tokio::test]
async fn without_the_storage_for_data_the_server_starts() {
    let server = Server::with(&[
        "--versions",
        "/dev/null/versions",
        "--images",
        "/dev/null/images",
    ]);
    let mut c = server.owner().await;
    let i = info(&mut c).await;
    assert_eq!(
        (&i["version"], &i["possible"], &i["damaged"]),
        (&json!(this()), &json!(false), &json!(true))
    );
    assert_eq!(
        install(&mut c, update("9.0.1")).await.1["error"],
        "no-updates"
    );
    for (method, body) in [
        ("GET", None),
        (
            "POST",
            Some(json!({ "name": "a.iso", "size": 5, "stamp": 1 })),
        ),
    ] {
        let (status, body) = c.call(method, "/api/images", body).await;
        assert_eq!(
            (status, &body["error"]),
            (StatusCode::SERVICE_UNAVAILABLE, &json!("missing"))
        );
    }
    let mut page = c.page().await;
    common::has_control(&mut page).await;
}

/// What the updates with a system say about their server. It is the program under test, but only tagged versions can be in an update.
const SERVER: &str = "9.0.0";

async fn put_system(c: &mut Client, version: &str) -> (StatusCode, Value) {
    let parts = parts(version, program());
    install(c, system(version, SERVER, "sim", parts, 0)).await
}

async fn back(c: &mut Client, system: bool) {
    let what = json!({ "password": PASSWORD, "system": system });
    let (status, body) = c.call("POST", "/api/update/back", Some(what)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

/// Both kinds of updates together: each system comes back with the server that it had, and all of them use the same settings.
#[tokio::test]
async fn a_new_system_stays_when_it_is_used_and_the_old_one_is_complete() {
    let mut d = Device::with_systems("60");
    let mut c = d.server.owner().await;
    let i = info(&mut c).await;
    assert_eq!(
        (&i["system"], &i["system_before"]),
        (&json!("1.0.0"), &Value::Null)
    );
    assert_eq!(install(&mut c, update("9.0.1")).await.0, StatusCode::OK);
    d.runs(2);
    let mut c = d.login().await;
    drop(c.page().await);
    d.says("start: version 9.0.1 works and stays", 1);

    // Its server would be older than the one that runs.
    assert_eq!(put_system(&mut c, "1.1.0").await.1["error"], "old");
    let new = system("1.1.0", "9.0.1", "sim", parts("1.1.0", program()), 0);
    assert_eq!(
        install(&mut c, new).await,
        (
            StatusCode::OK,
            json!({ "version": "1.1.0", "system": true })
        )
    );
    d.restarts();
    let mut c = d.login().await;
    let i = info(&mut c).await;
    // It begins with its own server. The way back to an older version of that is only for the other system.
    assert_eq!(
        i,
        json!({
            "version": this(), "before": null, "failed": null, "possible": true, "damaged": false, "board": "sim", "trial": true,
            "system": "1.1.0", "system_before": "1.0.0", "system_failed": null, "why": null, "system_unchosen": false,
            "test_keys": true,
            "look": { "on": false, "worked": null, "found": [] }
        })
    );
    assert_eq!(put_system(&mut c, "1.2.0").await.1["error"], "trial");
    drop(c.page().await);
    d.says("start: this system works and stays", 1);
    assert_eq!(info(&mut c).await["trial"], false);
    d.power_cut();
    let mut c = d.login().await;
    assert_eq!(info(&mut c).await["system"], "1.1.0");

    back(&mut c, true).await;
    d.restarts();
    let mut c = d.login().await;
    let i = info(&mut c).await;
    assert_eq!(
        (&i["system"], &i["version"], &i["before"]),
        (&json!("1.0.0"), &json!("9.0.1"), &json!(this()))
    );
    drop(c.page().await);
    d.says("start: this system works and stays", 1);
}

/// Nobody can open the page, or the power goes before somebody did.
#[tokio::test]
async fn a_new_system_that_nobody_uses_goes_away() {
    let mut d = Device::with_systems("5");
    let mut c = d.server.owner().await;
    assert_eq!(put_system(&mut c, "1.1.0").await.0, StatusCode::OK);
    d.restarts();
    d.restarts();
    let mut c = d.login().await;
    let failed = |i: &Value| {
        let get = |n: &str| i[n].as_str().unwrap_or("").to_owned();
        [get("system"), get("system_failed"), get("why")]
    };
    assert_eq!(failed(&info(&mut c).await), ["1.0.0", "1.1.0", "unused"]);

    assert_eq!(put_system(&mut c, "1.1.1").await.0, StatusCode::OK);
    d.restarts();
    d.power_cut();
    let mut c = d.login().await;
    assert_eq!(failed(&info(&mut c).await), ["1.0.0", "1.1.1", "restart"]);
}

/// The new server ends at once, or the new system does not start at all.
#[tokio::test]
async fn a_new_system_that_does_not_work_goes_away() {
    let mut d = Device::with_systems("60");
    let mut c = d.server.owner().await;
    let [kernel, image] = parts("1.1.0", program());
    let mut broken = image.clone();
    *broken.last_mut().unwrap() ^= 1;
    for (version, parts) in [
        ("1.1.0", [vec![0; 100], image]),
        ("1.1.1", [kernel, broken]),
    ] {
        let new = system(version, SERVER, "sim", parts, 0);
        assert_eq!(install(&mut c, new).await.0, StatusCode::OK);
        d.restarts();
        c = d.login().await;
        let i = info(&mut c).await;
        assert_eq!(
            (&i["system"], &i["system_failed"], &i["why"]),
            (&json!("1.0.0"), &json!(version), &json!("start"))
        );
    }
}

/// The kernel of the system in use cannot be loaded any more. The one before runs, and stays when somebody uses it.
#[tokio::test]
async fn the_owner_hears_that_the_other_system_runs() {
    let mut d = Device::with_systems("60");
    let mut c = d.server.owner().await;
    assert_eq!(put_system(&mut c, "1.1.0").await.0, StatusCode::OK);
    d.restarts();
    let c = d.login().await;
    drop(c.page().await);
    d.says("start: this system works and stays", 1);
    let kernel = d.card.as_ref().unwrap().0.join("b.kernel");
    let mut data = std::fs::read(&kernel).unwrap();
    data[..100].fill(0);
    std::fs::write(&kernel, data).unwrap();
    d.power_cut();
    let mut c = d.login().await;
    let i = info(&mut c).await;
    assert_eq!(
        (&i["system"], &i["system_unchosen"], &i["trial"]),
        (&json!("1.0.0"), &json!(true), &json!(false))
    );
    assert_eq!(
        (&i["system_failed"], &i["why"]),
        (&json!("1.1.0"), &json!("later"))
    );
    // Without the page nothing is overwritten.
    assert_eq!(put_system(&mut c, "1.2.0").await.1["error"], "trial");
    drop(c.page().await);
    d.says("start: this system works and stays", 1);
    assert_eq!(put_system(&mut c, "1.2.0").await.0, StatusCode::OK);
    d.restarts();
    let mut c = d.login().await;
    assert_eq!(info(&mut c).await["system"], "1.2.0");
}

/// The processes that have this in their command line.
fn processes(what: &str) -> Vec<u32> {
    let all = std::fs::read_dir("/proc").unwrap().flatten();
    let all = all.filter(|e| {
        let args = std::fs::read(e.path().join("cmdline")).unwrap_or_default();
        String::from_utf8_lossy(&args)
            .replace('\0', " ")
            .contains(what)
    });
    all.filter_map(|e| e.file_name().to_str()?.parse().ok())
        .collect()
}

#[tokio::test]
async fn a_new_system_goes_away_when_its_server_ends() {
    let mut d = Device::with_systems("60");
    let mut c = d.server.owner().await;
    assert_eq!(put_system(&mut c, "1.1.0").await.0, StatusCode::OK);
    d.restarts();
    let program = d.card.as_ref().unwrap().0.join("program");
    // A role that starts looks like its parent for a moment.
    let server = eventually("one server", || {
        match processes(&format!("{} serve ", program.display()))[..] {
            [one] => Some(one),
            _ => None,
        }
    });
    let pid = rustix::process::Pid::from_raw(server.cast_signed()).unwrap();
    rustix::process::kill_process(pid, rustix::process::Signal::KILL).unwrap();
    d.restarts();
    let mut c = d.login().await;
    let i = info(&mut c).await;
    assert_eq!(
        (&i["system"], &i["system_failed"], &i["why"]),
        (&json!("1.0.0"), &json!("1.1.0"), &json!("ended"))
    );
}

/// The starting process is killed during the trial and starts again. The trial goes on, and does not begin anew.
#[tokio::test]
async fn a_restart_of_the_server_is_not_the_end_of_the_trial() {
    let mut d = Device::with_systems("60");
    let mut c = d.server.owner().await;
    assert_eq!(put_system(&mut c, "1.1.0").await.0, StatusCode::OK);
    d.restarts();
    d.server_cut();
    let mut c = d.login().await;
    let i = info(&mut c).await;
    assert_eq!((&i["system"], &i["trial"]), (&json!("1.1.0"), &json!(true)));
    drop(c.page().await);
    d.says("start: this system works and stays", 1);
    assert_eq!(put_system(&mut c, "1.1.0").await.1["error"], "old");
}

#[tokio::test]
async fn a_bad_system_changes_nothing() {
    let mut d = Device::with_systems("60");
    let mut c = d.server.owner().await;
    let card = d.card.as_ref().unwrap().0.clone();
    let there = || std::fs::read(card.join("b.kernel")).unwrap();
    let empty = there();
    let good = system("1.1.0", SERVER, "sim", parts("1.1.0", program()), 0);
    let make = |board, parts, by| system("1.1.0", SERVER, board, parts, by);
    let large = [vec![1; (1 << 20) + 1], vec![1]];
    for (data, word) in [
        (make("sim", parts("1.1.0", b"x"), 2), "signature"),
        (make("nanokvm-cube", parts("1.1.0", b"x"), 0), "board"),
        (make("sim", large, 0), "too-large"),
        (
            system("1.0.0", SERVER, "sim", parts("1.0.0", b"x"), 0),
            "old",
        ),
        (good[..1000].to_vec(), "cut"),
    ] {
        let (status, body) = install(&mut c, data).await;
        assert_eq!(
            (status, &body["error"]),
            (StatusCode::CONFLICT, &json!(word))
        );
    }
    let mut changed = good.clone();
    *changed.last_mut().unwrap() ^= 1;
    assert_eq!(install(&mut c, changed).await.1["error"], "damaged");
    assert_ne!(there(), empty, "this one was written");
    // It was not whole, so nothing starts it. The system that runs is as before.
    d.power_cut();
    let mut c = d.login().await;
    let i = info(&mut c).await;
    assert_eq!(
        (&i["system"], &i["system_before"]),
        (&json!("1.0.0"), &Value::Null)
    );
    assert_eq!(install(&mut c, good).await.0, StatusCode::OK);
    d.restarts();
}

/// A web role that was taken over could ask for that. If it worked, the device would start what was written only in part.
#[tokio::test]
async fn nobody_goes_back_to_a_system_that_is_being_overwritten() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut d = Device::with_systems("60");
    let mut c = d.server.owner().await;
    assert_eq!(put_system(&mut c, "1.1.0").await.0, StatusCode::OK);
    d.restarts();
    let mut c = d.login().await;
    drop(c.page().await);
    d.says("start: this system works and stays", 1);

    let new = system("1.2.0", SERVER, "sim", parts("1.2.0", program()), 0);
    let (last, first) = new.split_last().unwrap();
    let allowed = permit(&mut c).await;
    let head = format!(
        "PUT /api/update HTTP/1.1\r\nhost: {}\r\norigin: {}\r\ncookie: __Host-gluur={}\r\nupdate-permit: {}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        c.address,
        c.origin(),
        c.cookie.clone().unwrap(),
        allowed,
        new.len()
    );
    let mut upload = c.connect().await;
    upload.write_all(head.as_bytes()).await.unwrap();
    upload.write_all(first).await.unwrap();
    upload.flush().await.unwrap();
    for system in [true, false] {
        let what = json!({ "password": PASSWORD, "system": system });
        c.call("POST", "/api/update/back", Some(what)).await;
    }
    d.says("start: nobody can go back while an update is installed", 1);
    upload.write_all(&[*last]).await.unwrap();
    let mut answer = String::new();
    let _ = upload.read_to_string(&mut answer).await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    d.restarts();
    let mut c = d.login().await;
    assert_eq!(info(&mut c).await["system"], "1.2.0");
}

/// An update that breaks off has already taken the place of the version before.
#[tokio::test]
async fn after_going_back_to_nothing_updates_still_work() {
    let d = Device::start("60");
    let mut c = d.server.owner().await;
    for (n, version) in ["9.0.1", "9.0.2"].into_iter().enumerate() {
        assert_eq!(install(&mut c, update(version)).await.0, StatusCode::OK);
        d.runs(n + 2);
        c = d.login().await;
        drop(c.page().await);
        d.says(&format!("start: version {version} works and stays"), 1);
    }
    let mut bad = update("9.0.3");
    *bad.last_mut().unwrap() ^= 1;
    assert_eq!(install(&mut c, bad).await.0, StatusCode::CONFLICT);
    back(&mut c, false).await;
    d.says("start: there is no version to go back to", 1);
    d.runs(4);
    let mut c = d.login().await;
    let i = info(&mut c).await;
    assert_eq!(
        (&i["version"], &i["before"]),
        (&json!("9.0.2"), &Value::Null)
    );
    assert_eq!(install(&mut c, update("9.0.3")).await.0, StatusCode::OK);
    d.runs(5);
}
