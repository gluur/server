//! Setup, login, sessions and what the web role refuses.

mod common;

use common::{PASSWORD, Server, closed, code_of};
use futures_util::{SinkExt, StreamExt};
use http_body_util::Full;
use hyper::{Request, StatusCode};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_tungstenite::tungstenite::Message;

#[tokio::test]
async fn from_the_first_start_to_the_end_of_a_session() {
    let server = Server::start();
    let mut c = server.client();
    assert_eq!(
        c.call("GET", "/api/state", None).await.1,
        json!({ "setup": true, "signedIn": false, "user": null, "passkeys": false })
    );
    assert_eq!(c.login(PASSWORD).await.0, StatusCode::CONFLICT);
    assert_eq!(
        c.setup("AAAA-AAAA", PASSWORD).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        c.setup(&server.code(), "short").await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(c.setup(&server.code(), PASSWORD).await.0, StatusCode::OK);
    server.output.wait("The setup code is no longer needed.");
    let mut state = c.call("GET", "/api/state", None).await.1;
    let user = state["user"].take();
    assert_eq!(
        state,
        json!({ "setup": false, "signedIn": true, "user": null, "passkeys": false })
    );
    assert_eq!(user["name"], "admin");
    assert_eq!(user["rights"].as_array().unwrap().len(), 8);
    assert_eq!(
        server.client().setup(&server.code(), PASSWORD).await.0,
        StatusCode::CONFLICT
    );

    let mut other = server.client();
    assert_eq!(
        other.call("GET", "/api/sessions", None).await.0,
        StatusCode::UNAUTHORIZED
    );
    let (status, body) = other.login("wrong password").await;
    assert_eq!(
        (status, &body["error"]),
        (StatusCode::FORBIDDEN, &json!("wrong"))
    );
    assert_eq!(other.login(PASSWORD).await.0, StatusCode::OK);

    // The first browser ends the session of the second; its open page closes too.
    let mut page = other.page().await;
    let (_, list) = c.call("GET", "/api/sessions", None).await;
    let list = list.as_array().unwrap();
    assert_eq!(list.len(), 2);
    let id = list.iter().find(|s| s["current"] == false).unwrap()["id"]
        .as_str()
        .unwrap();
    assert_eq!(
        c.call("DELETE", &format!("/api/sessions/{id}"), None)
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(closed(&mut page).await, 4001);
    assert_eq!(
        other.call("GET", "/api/sessions", None).await.0,
        StatusCode::UNAUTHORIZED
    );

    // A new password ends everything else.
    assert_eq!(other.login(PASSWORD).await.0, StatusCode::OK);
    let mut page = other.page().await;
    let change = json!({ "old": PASSWORD, "new": "another password" });
    assert_eq!(
        c.call("POST", "/api/password", Some(change)).await.0,
        StatusCode::OK
    );
    assert_eq!(closed(&mut page).await, 4001);
    assert_eq!(
        c.call("GET", "/api/sessions", None)
            .await
            .1
            .as_array()
            .unwrap()
            .len(),
        1
    );

    assert_eq!(
        c.call("POST", "/api/logout", Some(json!({}))).await.0,
        StatusCode::OK
    );
    assert!(c.cookie.is_none());
    assert_eq!(c.login(PASSWORD).await.0, StatusCode::FORBIDDEN);
    assert_eq!(c.login("another password").await.0, StatusCode::OK);
    for _ in 0..3 {
        c.login("wrong password").await;
    }
    let (status, body) = c.login("another password").await;
    assert_eq!(
        (status, &body["error"]),
        (StatusCode::TOO_MANY_REQUESTS, &json!("wait"))
    );
    assert!(body["seconds"].as_u64().unwrap() >= 1);
}

#[tokio::test]
async fn requests_from_other_sites_are_refused() {
    let server = Server::start();
    let c = server.owner().await;
    let request = |origin: Option<&str>| {
        let mut r = Request::post("/api/logout").header("content-type", "application/json");
        if let Some(o) = origin {
            r = r.header("origin", o);
        }
        r.body(Full::from("{}")).unwrap()
    };
    for origin in [
        None,
        Some("null"),
        Some("https://evil.example"),
        Some("http://127.0.0.1"),
    ] {
        assert_eq!(
            c.send(request(origin)).await.status(),
            StatusCode::FORBIDDEN,
            "{origin:?}"
        );
        assert_eq!(
            c.live(origin).await.err(),
            Some(StatusCode::FORBIDDEN),
            "{origin:?}"
        );
    }
    assert_eq!(
        server.client().live(Some(&c.origin())).await.err(),
        Some(StatusCode::UNAUTHORIZED)
    );
    // The session is still there.
    assert!(c.live(Some(&c.origin())).await.is_ok());
}

#[tokio::test]
async fn every_answer_has_the_protecting_headers() {
    let server = Server::start();
    let c = server.client();
    for path in ["/", "/app.js", "/api/state", "/api/sessions", "/nothing"] {
        let r = c
            .send(Request::get(path).body(Full::default()).unwrap())
            .await;
        let csp = r.headers()["content-security-policy"].to_str().unwrap();
        assert!(
            csp.contains("default-src 'none'") && !csp.contains("unsafe"),
            "{path}"
        );
        assert_eq!(r.headers()["x-content-type-options"], "nosniff");
        assert_eq!(r.headers()["referrer-policy"], "no-referrer");
        assert!(r.headers().get("access-control-allow-origin").is_none());
    }
}

#[tokio::test]
async fn junk_does_not_stop_the_web_role() {
    let server = Server::start();
    let mut c = server.owner().await;
    // Not TLS at all.
    let mut tcp = tokio::net::TcpStream::connect(server.address)
        .await
        .unwrap();
    tcp.write_all(b"GET / HTTP/1.1\r\n\r\n").await.unwrap();
    let _ = tcp.read_to_end(&mut Vec::new()).await;
    // Not HTTP.
    let mut tls = c.connect().await;
    tls.write_all(&[0xff; 4096]).await.unwrap();
    let _ = tls.read_to_end(&mut Vec::new()).await;
    // Bodies that are too large, of the wrong kind, or have unknown fields.
    let big = json!({ "password": "x".repeat(10_000) });
    assert_eq!(
        c.call("POST", "/api/login", Some(big)).await.0,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    for body in [
        json!(1),
        json!({}),
        json!({ "password": 1 }),
        json!({ "password": "", "x": 1 }),
    ] {
        assert_eq!(
            c.call("POST", "/api/login", Some(body)).await.0,
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    let bad = [
        Message::binary(vec![]),
        Message::binary(vec![9; 9]),
        // A mouse position and a key that do not exist.
        Message::binary(vec![2, 0, 0xff, 0xff, 0, 0, 0]),
        Message::binary(vec![1, 0, 0xff, 0, 0, 0, 0, 0]),
        Message::text("{"),
        Message::text(r#"{"type":"nothing"}"#),
    ];
    for m in bad {
        let mut page = c.page().await;
        page.send(m.clone()).await.unwrap();
        assert_eq!(closed(&mut page).await, 4003, "{m:?}");
    }
    // An offer that is no offer is refused, but the page can go on.
    let mut page = c.page().await;
    page.send(Message::text(r#"{"type":"offer","sdp":"junk"}"#))
        .await
        .unwrap();
    loop {
        let m = page.next().await.unwrap().unwrap();
        if m.is_text() && m.to_text().unwrap().contains("refused") {
            break;
        }
    }
    assert_eq!(
        server.typed(),
        Vec::<String>::new(),
        "nothing may reach the attached computer"
    );
    assert_eq!(c.call("GET", "/api/sessions", None).await.0, StatusCode::OK);
}

/// Who can get in is changed only by somebody who is logged in and knows the password.
#[tokio::test]
async fn passkeys_and_the_certificate_need_a_login_and_the_password() {
    let server = Server::start();
    let mut c = server.owner().await;
    let password = |p: &str| json!({ "password": p });
    let certificate = json!({ "text": "", "password": "wrong password" });
    let calls = [
        ("GET", "/api/passkeys", None),
        ("POST", "/api/passkeys/new", Some(password(PASSWORD))),
        ("DELETE", "/api/passkeys/x", None),
        ("GET", "/api/certificate", None),
        ("POST", "/api/certificate", Some(certificate.clone())),
        ("POST", "/api/certificate/reset", Some(password(PASSWORD))),
    ];
    for (method, path, body) in calls {
        let (status, _) = server.client().call(method, path, body).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path}");
    }
    // The page is open under a number here, and then there are no passkeys.
    for path in ["/api/passkeys/new", "/api/passkey-login/new"] {
        let (status, body) = c.call("POST", path, Some(password(PASSWORD))).await;
        assert_eq!(
            (status, &body["error"]),
            (StatusCode::CONFLICT, &json!("address"))
        );
    }
    let wrong = c.call("POST", "/api/certificate", Some(certificate)).await;
    assert_eq!(wrong.0, StatusCode::FORBIDDEN);
    let wrong = c.call(
        "POST",
        "/api/certificate/reset",
        Some(password("wrong password")),
    );
    assert_eq!(wrong.await.0, StatusCode::FORBIDDEN);
    let bad = json!({ "text": "x", "password": PASSWORD });
    let (status, body) = c.call("POST", "/api/certificate", Some(bad)).await;
    assert_eq!(
        (status, &body["error"]),
        (StatusCode::UNPROCESSABLE_ENTITY, &json!("certificate"))
    );
    let long = json!({ "text": "x".repeat(70_000), "password": PASSWORD });
    let (status, _) = c.call("POST", "/api/certificate", Some(long)).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn a_login_needs_the_code_of_the_app() {
    let server = Server::start();
    let mut c = server.owner().await;
    let r = c.call(
        "POST",
        "/api/codes/new",
        Some(json!({ "password": PASSWORD })),
    );
    let (_, new) = r.await;
    let secret = new["secret"].as_str().unwrap();
    assert!(new["link"].as_str().unwrap().contains(secret));
    let rows = new["picture"].as_array().unwrap();
    assert!(rows.len() > 20 && rows.iter().all(|r| r.as_str().unwrap().len() == rows.len()));
    let on = json!({ "code": code_of(secret, 0) });
    let (status, on) = c.call("POST", "/api/codes", Some(on)).await;
    assert_eq!(
        (status, on["recovery"].as_array().unwrap().len()),
        (StatusCode::OK, 10)
    );

    let mut other = server.client();
    let mut login = async |code: Option<&str>| {
        let mut body = json!({ "name": "admin", "password": PASSWORD });
        if let Some(code) = code {
            body["code"] = code.into();
        }
        let (status, answer) = other.call("POST", "/api/login", Some(body)).await;
        (
            status.as_u16(),
            answer["error"].as_str().unwrap_or_default().to_owned(),
        )
    };
    assert_eq!(login(None).await, (403, "code".into()));
    // The one that turned it on is used up.
    assert_eq!(login(Some(&code_of(secret, 0))).await.0, 403);
    assert_eq!(login(Some(&code_of(secret, 1))).await, (200, String::new()));
    assert_eq!(
        login(on["recovery"][0].as_str()).await,
        (200, String::new())
    );
    let (_, info) = c.call("GET", "/api/codes", None).await;
    assert_eq!((&info["on"], &info["recovery"]), (&true.into(), &9.into()));
    let log = server.output.text();
    assert!(
        log.contains("web: \"admin\" used a recovery code; 9 are left"),
        "{log}"
    );
    assert!(!log.contains(secret) && !log.contains(on["recovery"][1].as_str().unwrap()));

    let off = json!({ "password": "not my password" });
    assert_eq!(
        c.call("DELETE", "/api/codes", Some(off)).await.0,
        StatusCode::FORBIDDEN
    );
    let off = json!({ "password": PASSWORD });
    assert_eq!(
        c.call("DELETE", "/api/codes", Some(off)).await.0,
        StatusCode::OK
    );
    assert_eq!(login(None).await, (200, String::new()));
}

#[tokio::test]
async fn the_setup_code_in_a_file_stays_valid_until_the_setup() {
    use std::os::unix::fs::{MetadataExt, symlink};
    let dir = common::Dir::new();
    let (file, other) = (dir.0.join("setup-code"), dir.0.join("other"));
    // What is there already is replaced, and a link is not followed.
    std::fs::write(&other, "untouched").unwrap();
    symlink(&other, &file).unwrap();
    let options = ["--setup-code-file", file.to_str().unwrap()];
    let mut server = Server::with(&options);
    let kept = server.dir.0.join("setup-code");
    let code = server.code();
    assert_eq!(code.len(), 14);
    let is_there = || {
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        (text == format!("{code}\n")).then_some(())
    };
    common::eventually("the file", is_there);
    for f in [&file, &kept] {
        let m = std::fs::symlink_metadata(f).unwrap();
        assert!(m.is_file() && m.mode() & 0o777 == 0o600);
    }
    assert_eq!(std::fs::read_to_string(&other).unwrap(), "untouched");

    // The web role starts again.
    let role = server.role("web").unwrap();
    let pid = rustix::process::Pid::from_raw(role.cast_signed()).unwrap();
    rustix::process::kill_process(pid, rustix::process::Signal::KILL).unwrap();
    common::eventually("a new web role", || {
        server.role("web").filter(|new| *new != role)
    });
    common::eventually("the same code twice", || {
        let text = server.output.text();
        (text.matches(&format!("Setup code: {code}")).count() == 2).then_some(())
    });
    is_there().expect("the same code in the file");

    // The device restarts, and /run is empty.
    std::fs::remove_file(&file).unwrap();
    server.restart(&options);
    assert_eq!(server.code(), code);
    common::eventually("the file is there again", is_there);
    let mut c = server.client();
    assert_eq!(
        c.setup("ABCD-EFGH-JKMN", PASSWORD).await.0,
        StatusCode::FORBIDDEN
    );
    // As a person may type it.
    let typed = code.to_lowercase().replace('-', " ");
    assert_eq!(c.setup(&typed, PASSWORD).await.0, StatusCode::OK);
    common::eventually("the files go", || {
        (!file.exists() && !kept.exists()).then_some(())
    });
    assert_eq!(
        std::fs::read_dir(&dir.0).unwrap().count(),
        1,
        "only the other file"
    );

    // The power went after the user was stored and before the code was removed, or `import-config` made the user.
    std::fs::write(&kept, format!("{code}\n")).unwrap();
    server.restart(&options);
    common::eventually("the old code goes", || (!kept.exists()).then_some(()));
    assert!(!file.exists() && !server.output.text().contains("Setup code"));
    assert_eq!(
        server.client().setup(&code, PASSWORD).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(server.client().login(PASSWORD).await.0, StatusCode::OK);
}

#[tokio::test]
async fn without_a_file_each_start_has_another_setup_code() {
    let mut server = Server::start();
    let code = server.code();
    assert_eq!(code.len(), 9);
    assert!(!server.dir.0.join("setup-code").exists());
    server.restart(&[]);
    assert_ne!(server.code(), code);
    assert_eq!(
        server.client().setup(&code, PASSWORD).await.0,
        StatusCode::FORBIDDEN
    );
}
