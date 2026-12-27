//! The network settings over the web, with a simulated network: trial, way back, and who may do what.

mod common;

use std::time::Duration;

use common::{PASSWORD, Server, lines, signal};
use gluur_client::Client;
use hyper::StatusCode;
use rustix::process::Signal;
use serde_json::{Value, json};

async fn look(c: &mut Client) -> Value {
    let (status, body) = c.call("GET", "/api/network", None).await;
    assert_eq!(status, StatusCode::OK);
    body
}

async fn change(c: &mut Client, wired: Value, wireless: Value) -> (StatusCode, Value) {
    let b = json!({ "password": PASSWORD, "wired": wired, "wireless": wireless });
    c.call("POST", "/api/network", Some(b)).await
}

async fn keep(c: &mut Client) -> (StatusCode, Value) {
    c.call("POST", "/api/network/keep", Some(json!({}))).await
}

async fn until(c: &mut Client, phase: &str) -> Value {
    for _ in 0..300 {
        let s = look(c).await;
        if s["phase"] == phase {
            return s;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("never {phase}");
}

fn used(server: &Server) -> Vec<String> {
    lines(&server.dir.0.join("sim/sim-network.log"))
}

fn fixed() -> Value {
    json!({ "address": "192.0.2.77", "prefix": 24, "router": "192.0.2.1", "dns": ["192.0.2.1"] })
}

fn home(secret: Value) -> Value {
    json!({ "network": "Home", "open": false, "secret": secret, "hidden": false, "address": null })
}

#[tokio::test]
async fn new_settings_stay_only_when_somebody_confirms_them() {
    let server = Server::with(&["--network-trial", "8"]);
    let mut c = server.owner().await;
    let s = look(&mut c).await;
    assert_eq!((&s["phase"], &s["wired"]), (&json!("stored"), &Value::Null));
    assert_eq!(s["links"][0]["addresses"][0], "192.0.2.10/24");

    let (status, s) = change(&mut c, fixed(), home("correct horse".into())).await;
    assert_eq!((status, &s["phase"]), (StatusCode::OK, &json!("soon")));
    // The answer came over the old settings, so that does not count.
    assert_eq!(keep(&mut c).await.0, StatusCode::CONFLICT);
    let s = until(&mut c, "trial").await;
    assert_eq!(s["links"][0]["addresses"][0], "192.0.2.77/24");
    assert_eq!(s["links"][1]["network"], "Home");
    assert!(!s.to_string().contains("horse"));
    let (status, body) = change(&mut c, Value::Null, Value::Null).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"], "network-now");
    let s = until(&mut c, "stored").await;
    assert_eq!((&s["wired"], &s["cameBack"]), (&Value::Null, &json!(true)));

    change(&mut c, fixed(), home("correct horse".into())).await;
    until(&mut c, "trial").await;
    assert_eq!(keep(&mut c).await.1["phase"], "stored");
    tokio::time::sleep(Duration::from_secs(9)).await;
    let s = look(&mut c).await;
    assert_eq!((&s["wired"], &s["cameBack"]), (&fixed(), &json!(false)));

    // The role comes back with the same settings, and it still knows the password.
    let n = used(&server).len();
    signal(&server, "net", Signal::KILL);
    common::eventually("the settings again", || {
        (used(&server).len() > n).then_some(())
    });
    assert_eq!(used(&server)[n], used(&server)[n - 1]);
    for _ in 0..50 {
        if c.call("GET", "/api/network", None).await.0 == StatusCode::OK {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(
        change(&mut c, Value::Null, home(Value::Null)).await.0,
        StatusCode::OK
    );
    let s = until(&mut c, "trial").await;
    assert_eq!(s["links"][1]["connected"], true);
    assert!(!server.output.text().contains("horse"));
}

#[tokio::test]
async fn only_the_owner_with_the_password_changes_the_network() {
    let server = Server::start();
    let mut c = server.owner().await;
    let mut stranger = server.client();
    let all = json!({ "password": PASSWORD, "wired": fixed(), "wireless": null });
    for (method, path, body) in [
        ("GET", "/api/network", None),
        ("POST", "/api/network", Some(all.clone())),
        ("POST", "/api/network/scan", Some(json!({}))),
        ("POST", "/api/network/keep", Some(json!({}))),
    ] {
        let (status, _) = stranger.call(method, path, body).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
    }
    let mut wrong = all;
    wrong["password"] = json!("not the password");
    let (status, _) = c.call("POST", "/api/network", Some(wrong)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let with = |name: &str, value: Value| {
        let mut f = fixed();
        f[name] = value;
        f
    };
    let radio = |name: &str, value: Value| {
        let mut w = home("correct horse".into());
        w[name] = value;
        w
    };
    for (wired, wireless) in [
        (with("prefix", 33.into()), Value::Null),
        (with("router", "198.51.100.1".into()), Value::Null),
        (with("address", "127.0.0.1".into()), Value::Null),
        (
            with("dns", json!(["9.9.9.9", "9.9.9.9", "9.9.9.9", "9.9.9.9"])),
            Value::Null,
        ),
        (Value::Null, radio("network", "".into())),
        (Value::Null, radio("network", "x".repeat(33).into())),
        (Value::Null, radio("secret", "short".into())),
        // There is no known one.
        (Value::Null, radio("secret", Value::Null)),
        (with("address", "1.2.3.4; reboot".into()), Value::Null),
        (with("more", 1.into()), Value::Null),
    ] {
        let (status, body) = change(&mut c, wired, wireless).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    }
    // Whatever arrives, the role still works.
    for text in ["a\nb", "a\u{0}b"] {
        let (status, _) = change(&mut c, Value::Null, radio("network", text.into())).await;
        assert!(!status.is_success());
    }
    assert_eq!(look(&mut c).await["phase"], "stored");
    assert_eq!(used(&server).len(), 1);
    let (_, found) = c.call("POST", "/api/network/scan", Some(json!({}))).await;
    assert_eq!(found[0]["network"], "Home");
}

#[tokio::test]
async fn a_device_whose_network_belongs_to_others_says_so() {
    let server = Server::with(&["--network", "off"]);
    let mut c = server.owner().await;
    assert_eq!(look(&mut c).await, json!({ "possible": false }));
    let (status, body) = change(&mut c, fixed(), Value::Null).await;
    assert_eq!(
        (status, &body["error"]),
        (StatusCode::CONFLICT, &json!("no-network"))
    );
    assert!(server.role("net").is_none());
}
