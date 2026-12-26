//! Signed updates, from the upload to the way back. The "new versions" are copies of the program under test with another number, or
//! scripts that do not work. The key is made for the test and belongs to nobody.

mod common;
#[path = "common/updates.rs"]
mod updates;

use std::time::Duration;

use common::{PASSWORD, Server, eventually};
use gluur_client::Client;
use http_body_util::Full;
use hyper::{Request, StatusCode};
use serde_json::{Value, json};
use updates::{Device, program, retiring, signed, update};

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
        json!({ "version": this(), "before": null, "failed": null, "possible": true, "damaged": false })
    );
    let (status, body) = install(&mut c, update("9.0.1")).await;
    assert_eq!(
        (status, body),
        (StatusCode::OK, json!({ "version": "9.0.1" }))
    );

    // It runs, but is still on trial. The password is the same, and all sessions ended.
    d.runs(2);
    d.says("start: version 9.0.1, on trial", 1);
    assert_eq!(
        c.call("GET", "/api/sessions", None).await.0,
        StatusCode::UNAUTHORIZED
    );
    let mut c = d.login().await;
    assert_eq!(info(&mut c).await["before"], this());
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
    // The launcher, the version, and its five roles.
    eventually("seven processes", || (ours().len() == 7).then_some(()));
    let new = ours()
        .iter()
        .filter(|a| a.contains("version=9.0.1"))
        .count();
    assert_eq!(new, 5, "{:?}", ours());
    drop(d);
    eventually("no process is left", || ours().is_empty().then_some(()));
    tokio::time::sleep(Duration::from_millis(1)).await;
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
