//! What must wait until it is stored that a new version or system stays: a restart before that brings the one before.

mod common;
#[path = "common/updates.rs"]
mod updates;

use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, Instant};

use common::{Dir, PASSWORD, eventually};
use gluur_client::Client;
use http_body_util::Full;
use hyper::{Request, StatusCode};
use serde_json::{Value, json};
use updates::{Device, parts, program, system, update};

/// A device where the system around the server can erase the settings and open the drive. Its program only says that it did.
fn device(two: bool) -> (Device, Dir) {
    let dir = Dir::new();
    let path = |name: &str| dir.0.join(name).to_str().unwrap().to_owned();
    fs::write(path("apply"), "#!/bin/sh\n").unwrap();
    fs::set_permissions(path("apply"), Permissions::from_mode(0o755)).unwrap();
    fs::write(path("reset"), "possible\n").unwrap();
    fs::write(path("drive"), "minutes 5\n").unwrap();
    let (settings, apply, reset, drive) =
        (path("system"), path("apply"), path("reset"), path("drive"));
    let options = [
        "--system-settings",
        &settings,
        "--system-changed",
        &apply,
        "--reset-file",
        &reset,
        "--usb-drive-file",
        &drive,
    ];
    (Device::with(two, &options), dir)
}

async fn install(c: &mut Client, data: Vec<u8>) {
    let b = json!({ "password": PASSWORD });
    let (_, body) = c.call("POST", "/api/update/permit", Some(b)).await;
    let r = Request::builder()
        .method("PUT")
        .uri("/api/update")
        .header("origin", c.origin())
        .header("update-permit", body["permit"].as_str().unwrap());
    let r = c.send(r.body(Full::from(data)).unwrap()).await;
    assert_eq!(r.status(), StatusCode::OK);
}

fn new_system() -> Vec<u8> {
    system("1.1.0", "9.0.0", "sim", parts("1.1.0", program()), 0)
}

/// Asks for the reset and for the drive.
async fn both(c: &mut Client) -> [(StatusCode, Value); 2] {
    let reset = json!({ "images": false, "password": PASSWORD });
    let drive = json!({ "password": PASSWORD });
    [
        c.call("POST", "/api/reset", Some(reset)).await,
        c.call("POST", "/api/usb-drive/open", Some(drive)).await,
    ]
}

async fn refused(c: &mut Client) {
    for (status, body) in both(c).await {
        assert_eq!(
            (status, &body["error"]),
            (StatusCode::CONFLICT, &json!("trial"))
        );
    }
}

/// Soon both work, and the server has not started again.
async fn allowed(d: &Device, c: &mut Client, wish: &Dir) {
    let end = Instant::now() + Duration::from_secs(20);
    let starts = || d.server.output.text().matches("web: listening").count();
    let before = starts();
    loop {
        let all = both(c).await;
        if all.iter().all(|(status, _)| *status == StatusCode::OK) {
            break;
        }
        assert!(Instant::now() < end, "{all:?}");
        common::a_moment().await;
    }
    assert_eq!(starts(), before);
    for name in ["factory-reset", "usb-drive-now"] {
        assert!(wish.0.join("system").join(name).exists(), "{name}");
    }
    // The page still says that the update worked.
    let i = c.call("GET", "/api/update", None).await.1;
    assert_eq!(i["new"], true);
}

#[tokio::test]
async fn after_a_new_version_is_stored_everything_works_without_another_start() {
    let (d, wish) = device(false);
    let mut c = d.server.owner().await;
    install(&mut c, update("9.0.1")).await;
    d.runs(2);
    let mut c = d.login().await;
    allowed(&d, &mut c, &wish).await;
    // A new web role hears it too.
    common::signal(&d.server, "web", rustix::process::Signal::KILL);
    d.runs(3);
    let mut c = d.login().await;
    allowed(&d, &mut c, &wish).await;
}

#[tokio::test]
async fn after_a_new_system_is_stored_everything_works_without_another_start() {
    let (mut d, wish) = device(true);
    let mut c = d.server.owner().await;
    install(&mut c, new_system()).await;
    d.restarts();
    let mut c = d.login().await;
    allowed(&d, &mut c, &wish).await;
}

/// Waits for the next try, which comes after a minute.
fn stored_later(d: &Device, line: &str) {
    let end = Instant::now() + Duration::from_secs(90);
    while !d.server.output.text().contains(line) {
        assert!(Instant::now() < end, "not stored: {line}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[tokio::test]
async fn a_version_that_cannot_be_stored_is_still_on_trial() {
    let (mut d, wish) = device(false);
    let mut c = d.server.owner().await;
    install(&mut c, update("9.0.1")).await;
    d.says("start: version 9.0.1 works and stays", 1);
    // As if it had only just been installed.
    d.server.kill();
    let state = "[trial]\nversion = \"9.0.1\"\nstarts = 2\n";
    fs::write(d.versions.0.join("state.toml"), state).unwrap();
    // A folder in the way of the new state: nothing can be stored, also not for root.
    let way = d.versions.0.join("state.new");
    d.starts_after(|| fs::create_dir(&way).unwrap());
    d.says("version 9.0.1 works, but that cannot be stored", 1);
    let mut c = d.login().await;
    common::a_moment().await;
    refused(&mut c).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    refused(&mut c).await;
    fs::remove_dir(&way).unwrap();
    refused(&mut c).await;
    stored_later(&d, "start: version 9.0.1 works and stays");
    allowed(&d, &mut c, &wish).await;
}

#[tokio::test]
async fn a_system_that_cannot_be_stored_is_still_on_trial() {
    let (mut d, wish) = device(true);
    let mut c = d.server.owner().await;
    install(&mut c, new_system()).await;
    let old = &mut d.server.child;
    eventually("the server ends", || old.try_wait().unwrap());
    let card = d.card.as_ref().unwrap().0.clone();
    board_sim::systems::boot(&card).unwrap();
    // The mark can be read, but not written.
    let mark = board_sim::systems::mark_file(&card);
    let may = |mode| fs::set_permissions(&mark, Permissions::from_mode(mode)).unwrap();
    d.starts_after(|| may(0o444));
    d.says("this system works, but that cannot be stored", 1);
    let mut c = d.login().await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    refused(&mut c).await;
    may(0o644);
    refused(&mut c).await;
    stored_later(&d, "start: this system works and stays");
    allowed(&d, &mut c, &wish).await;
}
