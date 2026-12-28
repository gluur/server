//! SSH and the password of `root`, with a program that stands for the system around the server.

mod common;
#[path = "common/device.rs"]
mod device;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use base64::Engine;
use base64::prelude::BASE64_STANDARD as BASE64;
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
        ("POST", "/api/ssh/keys"),
        ("POST", "/api/ssh/keys/remove"),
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

/// Whoever repairs the file with the users may need `root` for it.
#[tokio::test]
async fn root_stays_when_the_users_cannot_be_read() {
    let mut d = Device::new();
    d.server.owner().await;
    d.root_is(Some(PASSWORD));
    let (root, file) = (d.root(), d.path("web/auth.toml"));
    let users = fs::read(&file).unwrap();
    d.server.kill();
    fs::write(&file, "damaged").unwrap();
    d.restart();
    d.server
        .output
        .wait("web: the settings of this device cannot be read");
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    assert_eq!(d.root(), root);
    d.server.kill();
    fs::write(&file, users).unwrap();
    d.restart();
    let mut c = d.server.client();
    assert_eq!(c.login(PASSWORD).await.0, StatusCode::OK);
    assert_eq!(d.root(), root);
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
        json!({ "possible": true, "on": true, "keys": false, "root": true, "works": true, "first": { "me": true, "name": "Anna" }, "passkey": false, "builtIn": false, "damaged": false, "list": [] })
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

/// Makes a key with the real program. Gives the public line and the secret file.
fn keygen(d: &Device, kind: &str, bits: Option<&str>, name: &str) -> (String, PathBuf) {
    let file = d.path(&format!("key-{kind}-{}", bits.unwrap_or_default()));
    let mut c = Command::new("ssh-keygen");
    c.args(["-q", "-t", kind, "-N", "", "-C", name, "-f"])
        .arg(&file);
    if let Some(b) = bits {
        c.args(["-b", b]);
    }
    assert!(c.status().expect("ssh-keygen").success(), "{kind}");
    let public = fs::read_to_string(file.with_extension("pub")).unwrap();
    (public.trim_end().to_owned(), file)
}

/// The fingerprint as the real program shows it.
fn print_of(d: &Device, line: &str) -> String {
    let file = d.path("one.pub");
    fs::write(&file, format!("{line}\n")).unwrap();
    let mut c = Command::new("ssh-keygen");
    let r = c.args(["-l", "-f"]).arg(&file).output().unwrap();
    assert!(r.status.success(), "{line}");
    let text = String::from_utf8(r.stdout).unwrap();
    text.split(' ').nth(1).unwrap().to_owned()
}

async fn add(c: &mut Client, text: &str, password: &str) -> Answer {
    let body = json!({ "text": text, "password": password });
    c.call("POST", "/api/ssh/keys", Some(body)).await
}

async fn remove(c: &mut Client, print: &str, password: &str) -> Answer {
    let body = json!({ "print": print, "password": password });
    c.call("POST", "/api/ssh/keys/remove", Some(body)).await
}

#[tokio::test]
async fn keys_of_every_good_kind_are_added_and_removed() {
    let mut d = Device::new();
    let mut c = d.server.owner().await;
    d.root_is(Some(PASSWORD));
    has_run(&mut c).await;
    let mut lines: Vec<_> = [
        ("ed25519", None),
        ("ecdsa", Some("256")),
        ("ecdsa", Some("384")),
        ("ecdsa", Some("521")),
        ("rsa", Some("2048")),
        ("rsa", Some("4096")),
    ]
    .iter()
    .map(|(kind, bits)| keygen(&d, kind, *bits, &format!("{kind} of Zo\u{eb}")).0)
    .collect();
    // These need a real security key, so they are only read by the real program and not made by it.
    let part = |b: &[u8]| [&(b.len() as u32).to_be_bytes()[..], b].concat();
    let sk = |kind: &str, parts: &[&[u8]]| {
        let data: Vec<u8> = parts.iter().flat_map(|p| part(p)).collect();
        format!("{kind} {} on my keyring", BASE64.encode(data))
    };
    let inside = |line: &str| BASE64.decode(line.split(' ').nth(1).unwrap()).unwrap();
    let (ed, ec) = (inside(&lines[0]), inside(&lines[1]));
    let (a, b) = (
        "sk-ssh-ed25519@openssh.com",
        "sk-ecdsa-sha2-nistp256@openssh.com",
    );
    lines.push(sk(a, &[a.as_bytes(), &ed[ed.len() - 32..], b"ssh:"]));
    lines.push(sk(
        b,
        &[b.as_bytes(), b"nistp256", &ec[ec.len() - 65..], b"ssh:"],
    ));

    let text = lines.join("\r\n") + "\r\n";
    is(
        &add(&mut c, &text, "a wrong password").await,
        StatusCode::FORBIDDEN,
        "wrong",
    );
    assert_eq!(d.read("system/authorized_keys"), None);
    tokio::time::sleep(Duration::from_secs(2)).await;
    let r = add(&mut c, &text, PASSWORD).await;
    assert_eq!(r.0, StatusCode::OK, "{}", r.1);
    assert_eq!(r.1["done"], json!({ "added": 8, "old": [] }));
    let list = r.1["list"].as_array().unwrap();
    for (line, shown) in lines.iter().zip(list) {
        assert_eq!(shown["print"], json!(print_of(&d, line)), "{line}");
        let words: Vec<_> = line.splitn(3, ' ').collect();
        assert_eq!(
            (&shown["kind"], &shown["name"]),
            (&json!(words[0]), &json!(words[2]))
        );
    }
    // Neither the keys nor their file turn SSH on.
    assert_eq!((&r.1["on"], &r.1["keys"]), (&json!(false), &json!(true)));
    assert_eq!(d.read("system/ssh").unwrap(), "off\n");
    let file = d.read("system/authorized_keys").unwrap();
    assert_eq!(file, lines.join("\n") + "\n");
    let mode = fs::metadata(d.path("system/authorized_keys")).unwrap();
    assert_eq!(mode.permissions().mode() & 0o777, 0o600);
    let log = d.server.output.text();
    assert!(log.contains("\"admin\" adds a key for SSH: ssh-ed25519 SHA256:"));

    // The same one again, with another name.
    let same = lines[0].replace(" ed25519 of Zo\u{eb}", " new name");
    let r = add(&mut c, &same, PASSWORD).await;
    let old = json!([{ "name": "ed25519 of Zo\u{eb}", "print": print_of(&d, &same) }]);
    assert_eq!(r.1["done"], json!({ "added": 0, "old": old }));
    assert_eq!(d.read("system/authorized_keys").unwrap(), file);

    // A title is for one key alone, and it can start no line of its own.
    let titled = async |c: &mut Client, text: &str, name: &str| {
        let body = json!({ "text": text, "name": name, "password": PASSWORD });
        c.call("POST", "/api/ssh/keys", Some(body)).await
    };
    let (more, _) = keygen(&d, "rsa", Some("3072"), "old name");
    let two = format!("{more}\n{}", lines[0]);
    let r = titled(&mut c, &two, "both").await;
    assert_eq!(r.1, json!({ "error": "key", "line": 0, "why": "title" }));
    let name = " Work\nssh-ed25519 \u{202e}laptop\u{0} ";
    let r = titled(&mut c, &more, name).await;
    assert_eq!(r.0, StatusCode::OK, "{}", r.1);
    lines.push(more.replace(" old name", " Work ssh-ed25519 laptop"));
    assert_eq!(
        d.read("system/authorized_keys").unwrap(),
        lines.join("\n") + "\n"
    );

    d.restart();
    let mut c = d.server.client();
    c.login(PASSWORD).await;
    assert_eq!(ssh(&mut c).await["list"].as_array().unwrap().len(), 9);
    let print = print_of(&d, &lines[2]);
    is(
        &remove(&mut c, &print, "a wrong password").await,
        StatusCode::FORBIDDEN,
        "wrong",
    );
    tokio::time::sleep(Duration::from_secs(2)).await;
    let r = remove(&mut c, &print, PASSWORD).await;
    assert_eq!(r.0, StatusCode::OK, "{}", r.1);
    lines.remove(2);
    assert_eq!(
        d.read("system/authorized_keys").unwrap(),
        lines.join("\n") + "\n"
    );
    is(
        &remove(&mut c, &print, PASSWORD).await,
        StatusCode::NOT_FOUND,
        "gone",
    );
}

#[tokio::test]
async fn a_wrong_key_changes_nothing_and_is_not_repeated() {
    let d = Device::new();
    let mut c = d.server.owner().await;
    d.root_is(Some(PASSWORD));
    let (good, secret) = keygen(&d, "ed25519", None, "me");
    let secret = fs::read_to_string(secret).unwrap();
    let (weak, _) = keygen(&d, "rsa", Some("1024"), "old");
    let (curve, _) = keygen(&d, "ecdsa", Some("256"), "me");
    let r = add(&mut c, &good, PASSWORD).await;
    assert_eq!(r.0, StatusCode::OK, "{}", r.1);
    let before = d.read("system/authorized_keys").unwrap();
    let many: String = (0..50u8)
        .map(|n| {
            let data = [&[0, 0, 0, 11][..], b"ssh-ed25519", &[0, 0, 0, 32], &[n; 32]].concat();
            format!("ssh-ed25519 {}\n", BASE64.encode(data))
        })
        .collect();
    let other = curve.replace("ecdsa-sha2-nistp256 ", "ssh-ed25519 ");
    let ok = curve.as_str();
    for (text, line, why) in [
        (secret.clone(), 1, "private"),
        (format!("{ok}\n{secret}"), 2, "private"),
        (
            "PuTTY-User-Key-File-3: ssh-ed25519\nEncryption: none\n".into(),
            1,
            "private",
        ),
        (format!("{ok}\n\ncommand=\"/bin/sh\" {good}"), 3, "options"),
        (format!("{ok}\n{}", &good[..60]), 2, "damaged"),
        (other, 1, "damaged"),
        (weak, 1, "weak"),
        ("ssh-dss AAAAB3NzaC1kc3M= me".into(), 1, "dsa"),
        (
            "ssh-ed25519-cert-v01@openssh.com AAAA me".into(),
            1,
            "certificate",
        ),
        (format!("{ok}\u{1b}[2J"), 1, "sign"),
        ("hello".into(), 1, "kind"),
        (String::new(), 0, "none"),
        ("\n# only this\n".into(), 0, "none"),
        ("x".repeat(33 * 1024), 1, "long"),
        (many, 0, "many"),
    ] {
        let r = add(&mut c, &text, PASSWORD).await;
        assert_eq!(
            r,
            (
                StatusCode::UNPROCESSABLE_ENTITY,
                json!({ "error": "key", "line": line, "why": why })
            )
        );
        assert_eq!(d.read("system/authorized_keys").unwrap(), before, "{why}");
    }
    let r = add(&mut c, &"x".repeat(90 * 1024), PASSWORD).await;
    assert_eq!(r.0, StatusCode::PAYLOAD_TOO_LARGE);
    let log = d.server.output.text();
    let inside: Vec<_> = secret.lines().collect();
    assert!(inside.len() > 3 && inside.iter().all(|l| !log.contains(l)));
    // A damaged file counts as nothing. The page says so, and a new key replaces it.
    fs::write(
        d.path("system/authorized_keys"),
        format!("{before}rubbish\n"),
    )
    .unwrap();
    assert_eq!(turn(&mut c, true, PASSWORD).await.0, StatusCode::OK);
    let shown = ssh(&mut c).await;
    assert_eq!(
        (&shown["damaged"], &shown["keys"], &shown["list"]),
        (&json!(true), &json!(false), &json!([]))
    );
    let r = add(&mut c, &curve, PASSWORD).await;
    assert_eq!((r.0, &r.1["damaged"]), (StatusCode::OK, &json!(false)));
    assert_eq!(
        d.read("system/authorized_keys").unwrap(),
        format!("{curve}\n")
    );
}

#[tokio::test]
async fn the_last_key_takes_ssh_with_it_when_root_has_no_password() {
    let d = Device::new();
    let mut c = d.server.owner().await;
    d.root_is(Some(PASSWORD));
    let (one, two) = (
        keygen(&d, "ed25519", None, "one").0,
        keygen(&d, "ecdsa", Some("256"), "two").0,
    );
    let r = add(&mut c, &format!("{one}\n{two}"), PASSWORD).await;
    assert_eq!(r.0, StatusCode::OK, "{}", r.1);
    assert_eq!(turn(&mut c, true, PASSWORD).await.0, StatusCode::OK);
    let me = id(&mut c).await;
    let mut anna = second_administrator(&mut c).await;
    let body = json!({ "password": PASSWORD });
    let path = format!("/api/users/{me}");
    assert_eq!(
        anna.call("DELETE", &path, Some(body)).await.0,
        StatusCode::OK
    );
    d.root_is(None);
    // With keys it stays on, and with one of them too.
    let r = remove(&mut anna, &print_of(&d, &one), PASSWORD).await;
    assert_eq!((r.0, &r.1["on"]), (StatusCode::OK, &json!(true)), "{}", r.1);
    let r = remove(&mut anna, &print_of(&d, &two), PASSWORD).await;
    assert_eq!(
        (r.0, &r.1["on"]),
        (StatusCode::OK, &json!(false)),
        "{}",
        r.1
    );
    assert_eq!(r.1["works"], true, "off came before the key was gone");
    assert_eq!(d.read("system/ssh").unwrap(), "off\n");
    assert_eq!(d.read("system/authorized_keys"), None);
}

#[tokio::test]
async fn a_key_on_the_card_keeps_ssh_as_it_is() {
    let key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4f me";
    let d = Device::prepared(|dir| {
        fs::create_dir(dir.join("system")).unwrap();
        fs::write(
            dir.join("system/authorized_keys"),
            format!("# mine\n{key}\n"),
        )
        .unwrap();
    });
    let mut c = d.server.owner().await;
    d.root_is(Some(PASSWORD));
    let shown = ssh(&mut c).await;
    assert_eq!(
        (&shown["on"], &shown["list"][0]["name"]),
        (&json!(true), &json!("me"))
    );
    // Root has a password, so somebody can still log in without the key.
    let r = remove(&mut c, &print_of(&d, key), PASSWORD).await;
    assert_eq!((r.0, &r.1["on"]), (StatusCode::OK, &json!(true)), "{}", r.1);
    // A power cut before the file is stored, or a system that fails: nothing is half there.
    d.mode("fail");
    let r = add(&mut c, key, PASSWORD).await;
    is(&r, StatusCode::BAD_GATEWAY, "system");
    assert_eq!(
        d.read("system/authorized_keys").unwrap(),
        format!("{key}\n")
    );
}

#[tokio::test]
async fn keys_are_only_for_administrators_with_a_browser() {
    let d = Device::new();
    let mut c = d.server.owner().await;
    let less: Vec<_> = Rights::NAMES
        .iter()
        .map(|(_, n)| *n)
        .filter(|n| *n != "settings")
        .collect();
    let mut anna = user(&mut c, "Anna", &less).await;
    let key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4f me";
    let r = add(&mut anna, key, PASSWORD).await;
    is(&r, StatusCode::FORBIDDEN, "rights");
    let r = remove(&mut anna, "x", PASSWORD).await;
    is(&r, StatusCode::FORBIDDEN, "rights");
    assert_eq!(d.read("system/authorized_keys"), None);
    // On a device that does not want this there is nothing.
    let server = Server::start();
    let mut c = server.owner().await;
    is(
        &add(&mut c, key, PASSWORD).await,
        StatusCode::CONFLICT,
        "no-ssh",
    );
}
