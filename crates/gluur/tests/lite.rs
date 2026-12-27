//! A board without power control and display, such as the NanoKVM Lite: nothing speaks of them, and nothing looks for them.

mod common;
#[path = "common/updates.rs"]
mod updates;

use common::{PASSWORD, Server, ask, closed, has_control, user};
use gluur_client::Client;
use gluur_web::Rights;
use http_body_util::Full;
use hyper::{Request, StatusCode};
use serde_json::{Value, json};
use updates::{Device, parts, program, signed, system};

const LITE: &[&str] = &["--board", "sim-lite"];
const HERE: [&str; 7] = [
    "watch", "input", "drive", "images", "settings", "updates", "users",
];

async fn me(c: &mut Client) -> Value {
    c.call("GET", "/api/state", None).await.1["user"].take()
}

/// What each user has, by name.
async fn all(c: &mut Client, name: &str) -> Value {
    let list = c.call("GET", "/api/users", None).await.1;
    let mut users = list.as_array().unwrap().iter();
    users.find(|u| u["name"] == name).unwrap()["rights"].clone()
}

/// The log has no word about buttons and a display, and there is neither a file nor a process for them.
fn nothing_was_touched(server: &Server) {
    assert!(server.role("input").is_some() && server.role("drive").is_some());
    assert_eq!(server.role("screen"), None);
    let sim = server.dir.0.join("sim");
    let files = std::fs::read_dir(&sim).unwrap().flatten();
    for name in files.map(|f| f.file_name().into_string().unwrap()) {
        assert!(
            !name.contains("power") && !name.contains("display") && !name.contains("key"),
            "{name}"
        );
    }
    let log = server.output.text();
    assert!(!log.contains("button") && !log.contains("display"), "{log}");
}

#[tokio::test]
async fn nothing_speaks_of_power_or_a_display() {
    let server = Server::with(LITE);
    let mut admin = server.owner().await;
    let who = me(&mut admin).await;
    assert_eq!(
        (&who["rights"], &who["offered"]),
        (&json!(HERE), &json!(HERE))
    );
    // Still an administrator: this needs everything.
    let ssh = admin.call("GET", "/api/ssh", None).await;
    assert_eq!(ssh.0, StatusCode::OK);
    let screen = admin.call("GET", "/api/screen", None).await.1;
    assert_eq!(screen["possible"], false, "{screen}");

    // The permission does not exist, for a new user and for another one.
    let mut anna = user(&mut admin, "Anna", &["input", "drive"]).await;
    let id = me(&mut anna).await["id"].as_str().unwrap().to_owned();
    let new = json!({ "name": "Ben", "rights": ["watch", "power"], "secret": PASSWORD, "password": PASSWORD });
    let change = json!({ "change": { "rights": ["power"] }, "password": PASSWORD });
    for (path, body) in [
        ("/api/users".to_owned(), new),
        (format!("/api/users/{id}"), change),
    ] {
        let r = admin.call("POST", &path, Some(body)).await;
        assert_eq!(
            (r.0, &r.1["error"]),
            (StatusCode::UNPROCESSABLE_ENTITY, &json!("not-here"))
        );
    }
    assert_eq!(
        all(&mut admin, "Anna").await,
        json!(["watch", "input", "drive"])
    );

    // All that is offered makes a second administrator, who can take the place of the first.
    let mut second = user(&mut admin, "Second", &HERE).await;
    assert_eq!(second.call("GET", "/api/ssh", None).await.0, StatusCode::OK);

    // No press, not even by an administrator.
    let mut page = admin.page().await;
    has_control(&mut page).await;
    ask(&mut page, json!({ "type": "press", "press": "short" })).await;
    assert_eq!(closed(&mut page).await, 4003);
    nothing_was_touched(&server);
}

#[tokio::test]
async fn programs_do_not_hear_of_power() {
    let server = Server::with(LITE);
    let mut c = server.owner().await;
    let on = json!({ "on": true, "password": PASSWORD });
    assert_eq!(c.call("POST", "/api/mcp", Some(on)).await.0, StatusCode::OK);
    let body = json!({ "name": "agent", "days": null, "password": PASSWORD });
    let r = c.call("POST", "/api/tokens", Some(body)).await.1;
    let token = r["token"].as_str().unwrap().to_owned();
    let program = server.client();
    let ask = async |method: &str, params: Value| -> Value {
        let body = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
        let r = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("authorization", format!("Bearer {token}"));
        let r = program
            .send(r.body(Full::from(body.to_string())).unwrap())
            .await;
        serde_json::from_slice(r.body()).unwrap()
    };
    let begin = json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "x", "version": "1" } });
    let hello = ask("initialize", begin).await;
    let tools = ask("tools/list", json!({})).await;
    assert!(tools.to_string().contains("take_control"), "{tools}");
    let status = ask("tools/call", json!({ "name": "status", "arguments": {} })).await;
    assert!(
        status.to_string().contains("keyboard_and_mouse"),
        "{status}"
    );
    for text in [hello, tools, status] {
        let text = text.to_string();
        assert!(!text.contains("power") && !text.contains("reset"), "{text}");
    }
    let press = json!({ "name": "press_power", "arguments": { "button": "short" } });
    let r = ask("tools/call", press).await;
    assert!(
        r["error"]["message"]
            .as_str()
            .unwrap()
            .contains("Unknown tool"),
        "{r}"
    );
    nothing_was_touched(&server);
}

/// The settings come from a device with buttons. Everybody still gets in, nobody gets more, and only `power` is gone.
#[tokio::test]
async fn users_from_another_board_keep_their_login() {
    let mut server = Server::start();
    let mut admin = server.owner().await;
    user(&mut admin, "Operator", &["input", "power", "drive"]).await;
    user(&mut admin, "Porter", &["power"]).await;
    let most: Vec<_> = Rights::NAMES
        .iter()
        .map(|(_, n)| *n)
        .filter(|n| *n != "power")
        .collect();
    user(&mut admin, "Most", &most).await;

    server.kill();
    // What the simulated parts of the other board wrote.
    std::fs::remove_dir_all(server.dir.0.join("sim")).unwrap();
    server.restart(LITE);
    for (name, rights) in [
        ("admin", json!(HERE)),
        ("Operator", json!(["watch", "input", "drive"])),
        ("Porter", json!(["watch"])),
        ("Most", json!(HERE)),
    ] {
        let mut c = server.client();
        assert_eq!(c.login_as(name, PASSWORD).await.0, StatusCode::OK, "{name}");
        assert_eq!(me(&mut c).await["rights"], rights, "{name}");
        // Whoever was no administrator does not become one.
        let ssh = c.call("GET", "/api/ssh", None).await.0;
        assert_eq!(ssh == StatusCode::OK, name == "admin", "{name}");
        drop(c.page().await);
    }
    // Only an administrator can manage this one, who is one on a board with buttons too.
    let mut admin = server.client();
    admin.login_as("admin", PASSWORD).await;
    let id = me(&mut admin).await["id"].clone();
    let rename = json!({ "change": { "name": "chief", "rights": HERE }, "password": PASSWORD });
    let path = format!("/api/users/{}", id.as_str().unwrap());
    let r = admin.call("POST", &path, Some(rename)).await;
    assert_eq!(r.0, StatusCode::OK, "{}", r.1);
    nothing_was_touched(&server);

    server.restart(&[]);
    let mut admin = server.client();
    assert_eq!(admin.login_as("chief", PASSWORD).await.0, StatusCode::OK);
    let rights = me(&mut admin).await["rights"].clone();
    assert_eq!(rights.as_array().unwrap().len(), Rights::NAMES.len());
    let mut page = admin.page().await;
    has_control(&mut page).await;
}

#[tokio::test]
async fn each_board_takes_only_its_own_systems() {
    let make = |board| system("1.1.0", "9.0.0", board, parts("1.1.0", b"x"), 0);
    for (mine, other) in [("sim", "sim-lite"), ("sim-lite", "sim")] {
        let d = Device::with_systems_for(mine);
        let mut c = d.server.owner().await;
        for (data, error) in [
            (make(other), Some("board")),
            (signed("9.0.1", other, program(), 0), Some("board")),
            (make(mine), None),
        ] {
            let permit = json!({ "password": PASSWORD });
            let p = c.call("POST", "/api/update/permit", Some(permit)).await.1;
            let r = Request::builder()
                .method("PUT")
                .uri("/api/update")
                .header("origin", c.origin())
                .header("update-permit", p["permit"].as_str().unwrap());
            let r = c.send(r.body(Full::from(data)).unwrap()).await;
            let said: Value = serde_json::from_slice(r.body()).unwrap_or_default();
            assert_eq!(said["error"].as_str(), error, "{mine}: {said}");
        }
    }
}

#[test]
fn options_for_what_is_not_there_are_mistakes() {
    for more in [
        ["--screen", "on"],
        ["--screen-first-page", "8"],
        ["--power-button", "23"],
    ] {
        for board in ["sim-lite", "nanokvm-lite"] {
            if board == "sim-lite" && more[0] == "--power-button" {
                continue;
            }
            let mut c = std::process::Command::new(common::PROGRAM);
            c.args(["run", "--state", "/nowhere", "--board", board]);
            let out = c.args(more).output().unwrap();
            assert!(!out.status.success(), "{board} {more:?}");
        }
    }
}
