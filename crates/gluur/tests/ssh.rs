//! SSH and the password of `root`, with a program that stands for the system around the server.

mod common;
#[path = "common/device.rs"]
mod device;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use common::{PASSWORD, PROGRAM, Server, eventually, user};
use device::{Device, openssl};
use gluur_client::Client;
use gluur_web::Rights;
use hyper::StatusCode;
use serde_json::{Value, json};

type Answer = (StatusCode, Value);

async fn ssh(c: &mut Client) -> Value {
    let (status, body) = c.call("GET", "/api/ssh", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

async fn turn(c: &mut Client, on: bool, password: &str) -> Answer {
    let mut body = json!({ "on": on });
    if on {
        body["password"] = json!(password);
    }
    c.call("POST", "/api/ssh", Some(body)).await
}

async fn take(c: &mut Client, password: &str) -> Answer {
    let body = json!({ "password": password });
    c.call("POST", "/api/ssh/root", Some(body)).await
}

async fn set_password(c: &mut Client, old: &str, new: &str) {
    let body = json!({ "old": old, "new": new });
    let r = c.call("POST", "/api/password", Some(body)).await;
    assert_eq!(r.0, StatusCode::OK, "{}", r.1);
}

async fn id(c: &mut Client) -> String {
    let state = c.call("GET", "/api/state", None).await.1;
    state["user"]["id"].as_str().unwrap().to_owned()
}

async fn change(c: &mut Client, id: &str, change: Value) {
    let body = json!({ "change": change, "password": PASSWORD });
    let path = format!("/api/users/{id}");
    let r = c.call("POST", &path, Some(body)).await;
    assert_eq!(r.0, StatusCode::OK, "{}", r.1);
}

async fn second_administrator(c: &mut Client) -> Client {
    let all: Vec<_> = Rights::NAMES.iter().map(|(_, n)| *n).collect();
    user(c, "Anna", &all).await
}

/// The file comes before the program has run. Whoever makes the next run fail must wait for this one.
async fn has_run(c: &mut Client) {
    for _ in 0..200 {
        if ssh(c).await["root"] == true {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the program did not run");
}

fn is(answer: &Answer, status: StatusCode, error: &str) {
    assert_eq!(
        (answer.0, answer.1["error"].as_str().unwrap_or_default()),
        (status, error),
        "{}",
        answer.1
    );
}

#[tokio::test]
async fn without_a_system_that_wants_it_there_is_nothing() {
    let server = Server::start();
    let mut c = server.owner().await;
    assert_eq!(ssh(&mut c).await, json!({ "possible": false }));
    is(
        &turn(&mut c, true, PASSWORD).await,
        StatusCode::CONFLICT,
        "no-ssh",
    );
    is(
        &turn(&mut c, false, "").await,
        StatusCode::CONFLICT,
        "no-ssh",
    );
    is(
        &take(&mut c, PASSWORD).await,
        StatusCode::CONFLICT,
        "no-ssh",
    );
    set_password(&mut c, PASSWORD, "another password").await;
    let auth = fs::read_to_string(server.dir.0.join("web/auth.toml")).unwrap();
    assert!(!auth.contains("[root]") && !auth.contains("$6$"), "{auth}");
    assert!(!server.dir.0.join("system").exists());
}

#[tokio::test]
async fn root_has_the_password_of_the_first_administrator() {
    let mut d = Device::new();
    let mut c = d.server.owner().await;
    d.root_is(Some(PASSWORD));
    let file = fs::metadata(d.path("system/root-password")).unwrap();
    assert_eq!(file.permissions().mode() & 0o777, 0o600);
    let shown = ssh(&mut c).await;
    assert_eq!(shown["on"], false);
    assert_eq!(shown["first"], json!({ "me": true, "name": "admin" }));
    // The system hears of it, without anything on its command line.
    let line = format!("run 0  {}", d.root().unwrap().trim());
    eventually("the program ran", || d.runs().contains(&line).then_some(()));
    let env = d.read("env").unwrap();
    assert!(!env.contains(PASSWORD) && !env.contains("$6$"), "{env}");

    // Also a long one with other letters, by the user and by another administrator.
    let long = "pässwörd \u{1f511} with 'quotes' $6$ and more than sixty-four bytes of text in it";
    set_password(&mut c, PASSWORD, long).await;
    d.root_is(Some(long));
    let me = id(&mut c).await;
    let body = json!({ "name": "Anna", "rights": Rights::NAMES.iter().map(|(_, n)| *n).collect::<Vec<_>>(), "secret": PASSWORD, "password": long });
    let r = c.call("POST", "/api/users", Some(body)).await;
    assert_eq!(r.0, StatusCode::OK, "{}", r.1);
    let mut anna = d.server.client();
    assert_eq!(anna.login_as("Anna", PASSWORD).await.0, StatusCode::OK);
    d.root_is(Some(long));
    assert_eq!(
        ssh(&mut anna).await["first"],
        json!({ "me": false, "name": "admin" })
    );
    // Somebody else's password is not for root, and another name changes nothing.
    set_password(&mut anna, PASSWORD, PASSWORD).await;
    change(&mut anna, &me, json!({ "name": "chief" })).await;
    d.root_is(Some(long));
    change(&mut anna, &me, json!({ "secret": "from Anna, for you" })).await;
    d.root_is(Some("from Anna, for you"));

    let before = d.root();
    d.restart();
    let mut c = d.server.client();
    assert_eq!(
        c.login_as("chief", "from Anna, for you").await.0,
        StatusCode::OK
    );
    assert_eq!(ssh(&mut c).await["root"], true);
    assert_eq!(d.root(), before);
    let log = d.server.output.text();
    for secret in [PASSWORD, long, "from Anna", "$6$"] {
        assert!(!log.contains(secret), "{log}");
    }
}

#[tokio::test]
async fn ssh_is_turned_on_with_the_own_password_and_stays() {
    let mut d = Device::new();
    let mut c = d.server.owner().await;
    d.root_is(Some(PASSWORD));
    is(
        &turn(&mut c, true, "a wrong password").await,
        StatusCode::FORBIDDEN,
        "wrong",
    );
    let no_password = c
        .call("POST", "/api/ssh", Some(json!({ "on": true })))
        .await;
    is(&no_password, StatusCode::FORBIDDEN, "wrong");
    assert_eq!(d.read("system/ssh"), None);
    tokio::time::sleep(Duration::from_secs(3)).await;

    let r = turn(&mut c, true, PASSWORD).await;
    assert_eq!((r.0, &r.1["on"]), (StatusCode::OK, &json!(true)), "{}", r.1);
    assert_eq!(d.read("system/ssh").unwrap(), "on\n");
    assert!(d.runs().last().unwrap().starts_with("run 0 on $6$"));
    let mode = fs::metadata(d.path("system/ssh")).unwrap();
    assert_eq!(mode.permissions().mode() & 0o777, 0o644);
    d.server.output.wait("start: SSH is on");
    assert!(d.server.output.text().contains("\"admin\" turns SSH on"));

    d.restart();
    let mut c = d.server.client();
    c.login(PASSWORD).await;
    assert_eq!(ssh(&mut c).await["on"], true);
    // Off is quick.
    let r = turn(&mut c, false, "").await;
    assert_eq!((r.0, &r.1["on"]), (StatusCode::OK, &json!(false)));
    assert_eq!(d.read("system/ssh").unwrap(), "off\n");
}

#[tokio::test]
async fn a_token_for_programs_gives_no_access() {
    let d = Device::new();
    let mut c = d.server.owner().await;
    let body = json!({ "on": true, "password": PASSWORD });
    let on = c.call("POST", "/api/mcp", Some(body)).await;
    assert_eq!(on.0, StatusCode::OK, "{}", on.1);
    let about = json!({ "name": "agent", "days": null, "password": PASSWORD });
    let r = c.call("POST", "/api/tokens", Some(about)).await;
    let token = r.1["token"].as_str().unwrap_or_else(|| panic!("{}", r.1));
    let mut agent = d.server.client();
    agent.cookie = Some(token.to_owned());
    for (method, path) in [
        ("GET", "/api/ssh"),
        ("POST", "/api/ssh"),
        ("POST", "/api/ssh/root"),
    ] {
        let body = (method == "POST").then(|| json!({}));
        let r = agent.call(method, path, body).await;
        is(&r, StatusCode::UNAUTHORIZED, "login");
        let r = bearer(&d.server, token, method, path).await;
        assert!(r.starts_with("HTTP/1.1 401"), "{r}");
    }
}

async fn bearer(server: &Server, token: &str, method: &str, path: &str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let c = server.client();
    let mut s = c.connect().await;
    let head = format!(
        "{method} {path} HTTP/1.1\r\nhost: {}\r\norigin: {}\r\nauthorization: Bearer {token}\r\ncontent-type: application/json\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{{}}",
        c.address,
        c.origin(),
    );
    s.write_all(head.as_bytes()).await.unwrap();
    let mut answer = Vec::new();
    let _ = s.read_to_end(&mut answer).await;
    String::from_utf8_lossy(&answer).into_owned()
}

#[tokio::test]
async fn when_the_first_administrator_is_gone_root_is_locked_until_another_wants_it() {
    let mut d = Device::new();
    let mut c = d.server.owner().await;
    let me = id(&mut c).await;
    let mut anna = second_administrator(&mut c).await;
    d.root_is(Some(PASSWORD));
    is(
        &take(&mut anna, PASSWORD).await,
        StatusCode::CONFLICT,
        "state",
    );
    assert_eq!(turn(&mut anna, true, PASSWORD).await.0, StatusCode::OK);

    for less in [
        json!({ "enabled": false }),
        json!({ "rights": ["watch", "users"] }),
    ] {
        change(&mut anna, &me, less).await;
        d.root_is(None);
        eventually("SSH is off", || {
            (d.read("system/ssh")? == "off\n").then_some(())
        });
        let shown = ssh(&mut anna).await;
        assert_eq!(
            (&shown["first"], &shown["works"]),
            (&Value::Null, &json!(true))
        );
        // No key, no password.
        is(
            &turn(&mut anna, true, PASSWORD).await,
            StatusCode::CONFLICT,
            "ssh-nobody",
        );
        let all: Vec<_> = Rights::NAMES.iter().map(|(_, n)| *n).collect();
        change(&mut anna, &me, json!({ "enabled": true, "rights": all })).await;
        // Back again: the same user is the first, and has to log in once.
        assert_eq!(ssh(&mut anna).await["first"]["me"], false);
        assert_eq!(d.root().unwrap(), "!\n");
        let mut c = d.server.client();
        assert_eq!(c.login_as("admin", PASSWORD).await.0, StatusCode::OK);
        d.root_is(Some(PASSWORD));
        assert_eq!(turn(&mut c, true, PASSWORD).await.0, StatusCode::OK);
    }

    let body = json!({ "password": PASSWORD });
    let path = format!("/api/users/{me}");
    let r = anna.call("DELETE", &path, Some(body)).await;
    assert_eq!(r.0, StatusCode::OK, "{}", r.1);
    d.root_is(None);
    // It does not move by itself: not at a login, a new password or a restart.
    set_password(&mut anna, PASSWORD, "password of Anna").await;
    d.restart();
    let mut anna = d.server.client();
    assert_eq!(anna.login("password of Anna").await.0, StatusCode::OK);
    assert_eq!(ssh(&mut anna).await["first"], Value::Null);
    assert_eq!(d.root().unwrap(), "!\n");
    is(
        &take(&mut anna, PASSWORD).await,
        StatusCode::FORBIDDEN,
        "wrong",
    );
    tokio::time::sleep(Duration::from_secs(2)).await;
    let r = take(&mut anna, "password of Anna").await;
    assert_eq!(
        (r.0, &r.1["first"]["me"], &r.1["root"]),
        (StatusCode::OK, &json!(true), &json!(true))
    );
    d.root_is(Some("password of Anna"));
    set_password(&mut anna, "password of Anna", PASSWORD).await;
    d.root_is(Some(PASSWORD));
}

#[tokio::test]
async fn when_the_system_fails_root_is_locked_and_ssh_stays_off() {
    let d = Device::new();
    let mut c = d.server.owner().await;
    d.root_is(Some(PASSWORD));
    has_run(&mut c).await;
    d.mode("fail");
    is(
        &turn(&mut c, true, PASSWORD).await,
        StatusCode::BAD_GATEWAY,
        "system",
    );
    assert_eq!(d.read("system/ssh").unwrap(), "off\n");
    let shown = ssh(&mut c).await;
    assert_eq!(
        (&shown["on"], &shown["works"]),
        (&json!(false), &json!(false))
    );

    // The page's own password changes all the same.
    set_password(&mut c, PASSWORD, "another password").await;
    d.root_is(None);
    let mut other = d.server.client();
    assert_eq!(other.login(PASSWORD).await.0, StatusCode::FORBIDDEN);

    d.mode("");
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(other.login("another password").await.0, StatusCode::OK);
    d.root_is(Some("another password"));
    let r = turn(&mut c, true, "another password").await;
    assert_eq!((r.0, &r.1["works"]), (StatusCode::OK, &json!(true)));
}

#[tokio::test]
async fn a_program_that_hangs_is_ended_and_blocks_nobody() {
    let d = Device::new();
    let mut c = d.server.owner().await;
    d.root_is(Some(PASSWORD));
    has_run(&mut c).await;
    d.mode("hang");
    let mut second = common::other(&d.server).await;
    let since = Instant::now();
    let (r, ()) = tokio::join!(turn(&mut c, true, PASSWORD), async {
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert!(d.path("hangs").exists());
        let asked = Instant::now();
        assert_eq!(ssh(&mut second).await["possible"], true);
        let mut page = second.page().await;
        common::has_control(&mut page).await;
        assert!(asked.elapsed() < Duration::from_secs(5));
        d.mode("");
    });
    is(&r, StatusCode::BAD_GATEWAY, "system");
    assert!(since.elapsed() > Duration::from_secs(29));
    assert_eq!(d.read("system/ssh").unwrap(), "off\n");
    // With what it had started.
    let pid = d.read("hangs").unwrap();
    let left = PathBuf::from("/proc").join(pid.trim()).join("cmdline");
    eventually("its child is gone", || {
        fs::read(&left).unwrap_or_default().is_empty().then_some(())
    });
    assert!(turn(&mut c, true, PASSWORD).await.0 == StatusCode::OK);
}

#[tokio::test]
async fn what_cannot_be_stored_does_not_hold_up_the_password() {
    let d = Device::new();
    let mut c = d.server.owner().await;
    d.root_is(Some(PASSWORD));
    // Nothing can be written there, but removing works for whoever comes with a full disk.
    let new = d.path("system/root-password.new");
    fs::create_dir(&new).unwrap();
    set_password(&mut c, PASSWORD, "another password").await;
    d.server
        .output
        .wait("start: this cannot be stored: root has no password");
    let auth = d.read("web/auth.toml").unwrap();
    assert!(!auth.contains("mark = "), "{auth}");
    // The old one is still there for now. As soon as writing works it goes, at the latest at the next start.
    fs::remove_dir(&new).unwrap();
    let mut d = d;
    d.restart();
    d.root_is(None);
}

#[tokio::test]
async fn after_a_power_cut_both_sides_come_together() {
    let mut d = Device::new();
    let mut c = d.server.owner().await;
    d.root_is(Some(PASSWORD));
    turn(&mut c, true, PASSWORD).await;
    // The file is there, and the program did not run.
    d.server.kill();
    fs::remove_file(d.path("runs")).unwrap();
    d.restart();
    eventually("it runs at the start", || {
        d.runs().first()?.starts_with("run 0 on $6$").then_some(())
    });

    // The page has a new password, and the system has not heard of it.
    d.server.kill();
    let auth = d.read("web/auth.toml").unwrap();
    let mark = auth.lines().find(|l| l.starts_with("mark = ")).unwrap();
    let other = auth.replace(mark, "mark = \"0123456789abcdef\"");
    fs::write(d.path("web/auth.toml"), other).unwrap();
    d.restart();
    d.root_is(None);
    let mut c = d.server.client();
    c.login(PASSWORD).await;
    d.root_is(Some(PASSWORD));

    // An older version was here, which knows nothing of root.
    d.server.kill();
    let auth = d.read("web/auth.toml").unwrap();
    let (start, rest) = auth.split_once("[root]").unwrap();
    let rest = &rest[rest.find("[[users]]").unwrap()..];
    fs::write(d.path("web/auth.toml"), format!("{start}{rest}")).unwrap();
    d.restart();
    d.root_is(None);
    let mut c = d.server.client();
    c.login(PASSWORD).await;
    d.root_is(Some(PASSWORD));
    // Meanwhile nobody could log in, so it is off.
    let shown = ssh(&mut c).await;
    assert_eq!(
        (&shown["on"], &shown["works"]),
        (&json!(false), &json!(true))
    );
}

#[tokio::test]
async fn a_damaged_or_missing_file_means_locked_until_the_next_login() {
    let mut d = Device::new();
    d.server.owner().await;
    d.root_is(Some(PASSWORD));
    let good = d.root().unwrap();
    for bad in [None, Some(&good[..60]), Some("root:x\n"), Some("")] {
        d.server.kill();
        let file = d.path("system/root-password");
        match bad {
            Some(t) => fs::write(&file, t).unwrap(),
            None => fs::remove_file(&file).unwrap(),
        }
        d.restart();
        let mut c = d.server.client();
        assert_eq!(c.login(PASSWORD).await.0, StatusCode::OK);
        d.root_is(Some(PASSWORD));
        assert_eq!(ssh(&mut c).await["first"]["me"], true);
    }
}

#[tokio::test]
async fn an_image_with_a_key_has_ssh_on_without_a_password() {
    // The key of the owner, and one that is built into the image.
    for file in ["system/authorized_keys", "built-in-keys"] {
        let mut d = Device::prepared(|dir| {
            fs::create_dir(dir.join("system")).unwrap();
            fs::write(dir.join(file), "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4f me\n").unwrap();
        });
        let mut c = d.server.owner().await;
        let shown = ssh(&mut c).await;
        assert_eq!((&shown["on"], &shown["keys"]), (&json!(true), &json!(true)));
        assert_eq!(turn(&mut c, false, "").await.1["on"], false);
        assert_eq!(d.read("system/ssh").unwrap(), "off\n");
        // The choice counts, also at the next start.
        d.restart();
        let mut c = common::other(&d.server).await;
        assert_eq!(ssh(&mut c).await["on"], false);
        assert_eq!(turn(&mut c, true, PASSWORD).await.1["on"], true);
    }
}

/// The import and the server agree about the first administrator.
#[tokio::test]
async fn the_import_sets_root_and_the_server_keeps_it() {
    let mut d = Device::new();
    d.server.kill();
    let config =
        format!("[admin]\nname = \"Anna\"\npassword = \"{PASSWORD}\"\n[ssh]\nenabled = true\n");
    assert_eq!(d.server.import(Some(&config)), Some(0));
    let before = d.root().unwrap();
    assert_eq!(openssl(PASSWORD, &before), before);
    d.restart();
    let mut c = d.server.client();
    assert_eq!(c.login_as("Anna", PASSWORD).await.0, StatusCode::OK);
    let shown = ssh(&mut c).await;
    assert_eq!(
        shown,
        json!({ "possible": true, "on": true, "keys": false, "root": true, "works": true, "first": { "me": true, "name": "Anna" }, "passkey": false })
    );
    assert_eq!(d.root().unwrap(), before);
}

#[test]
fn both_options_are_needed() {
    for options in [["--system-settings", "/x"], ["--system-changed", "/x"]] {
        let mut c = Command::new(PROGRAM);
        c.args(["run", "--board", "sim", "--state", "/nowhere"])
            .args(options);
        let out = c.output().unwrap();
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("--system-changed"));
    }
}
