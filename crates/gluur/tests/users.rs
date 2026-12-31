//! What each user may do, and that a change reaches what is open.

mod common;

use std::time::Duration;

use common::{PASSWORD, Server, ask, closed, eventually, has_control, hears, user};
use futures_util::{SinkExt, StreamExt};
use gluur_client::{Client, Page};
use gluur_web::{API, Need, Rights};
use hyper::StatusCode;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_tungstenite::tungstenite::Message;

/// Written by hand, and not taken from the program. `Err`: with or without a login. `Ok`: one of these permissions is enough, and without
/// any in the list every user may do it.
type Row = (
    &'static str,
    &'static str,
    Result<&'static [&'static str], ()>,
);
const TABLE: &[Row] = &[
    ("get", "/api/state", Err(())),
    ("post", "/api/setup", Err(())),
    ("post", "/api/login", Err(())),
    ("post", "/api/passkey-login/new", Err(())),
    ("post", "/api/passkey-login", Err(())),
    ("post", "/api/password", Ok(&[])),
    ("get", "/api/sessions", Ok(&[])),
    ("delete", "/api/sessions/{id}", Ok(&[])),
    ("get", "/api/passkeys", Ok(&[])),
    ("post", "/api/passkeys", Ok(&[])),
    ("post", "/api/passkeys/new", Ok(&[])),
    ("delete", "/api/passkeys/{id}", Ok(&[])),
    ("get", "/api/codes", Ok(&[])),
    ("post", "/api/codes", Ok(&[])),
    ("delete", "/api/codes", Ok(&[])),
    ("post", "/api/codes/new", Ok(&[])),
    ("post", "/api/codes/recovery", Ok(&[])),
    ("get", "/api/tokens", Ok(&[])),
    ("post", "/api/tokens", Ok(&[])),
    ("delete", "/api/tokens/{id}", Ok(&[])),
    ("post", "/api/mcp", Ok(&["settings"])),
    ("get", "/api/users", Ok(&["users"])),
    ("post", "/api/users", Ok(&["users"])),
    ("post", "/api/users/{id}", Ok(&["users"])),
    ("delete", "/api/users/{id}", Ok(&["users"])),
    ("get", "/api/certificate", Ok(&["settings"])),
    ("post", "/api/certificate", Ok(&["everything"])),
    ("post", "/api/certificate/reset", Ok(&["everything"])),
    ("get", "/api/acme", Ok(&["everything"])),
    ("post", "/api/acme", Ok(&["everything"])),
    ("get", "/api/network", Ok(&["settings"])),
    ("post", "/api/network", Ok(&["settings"])),
    ("post", "/api/network/scan", Ok(&["settings"])),
    ("post", "/api/network/keep", Ok(&["settings"])),
    ("get", "/api/time", Ok(&["settings"])),
    ("post", "/api/time", Ok(&["settings"])),
    ("get", "/api/usb-drive", Ok(&["everything"])),
    ("post", "/api/usb-drive", Ok(&["everything"])),
    ("post", "/api/usb-drive/open", Ok(&["everything"])),
    ("get", "/api/usb-speed", Ok(&["settings"])),
    ("post", "/api/usb-speed", Ok(&["settings"])),
    ("get", "/api/screen", Ok(&["settings"])),
    ("post", "/api/screen", Ok(&["settings"])),
    ("get", "/api/mouse", Ok(&["settings"])),
    ("post", "/api/mouse", Ok(&["settings"])),
    // Only for who has everything, so none of the permissions alone is enough.
    ("get", "/api/hostname", Ok(&["everything"])),
    ("post", "/api/hostname", Ok(&["everything"])),
    ("get", "/api/reset", Ok(&["everything"])),
    ("post", "/api/reset", Ok(&["everything"])),
    ("get", "/api/ssh", Ok(&["everything"])),
    ("post", "/api/ssh", Ok(&["everything"])),
    ("post", "/api/ssh/confirm", Ok(&["everything"])),
    ("post", "/api/ssh/root", Ok(&["everything"])),
    ("post", "/api/ssh/keys", Ok(&["everything"])),
    ("post", "/api/ssh/keys/remove", Ok(&["everything"])),
    ("get", "/api/update", Ok(&["updates"])),
    ("put", "/api/update", Ok(&["updates"])),
    ("post", "/api/update/permit", Ok(&["updates"])),
    ("post", "/api/update/back", Ok(&["updates"])),
    ("post", "/api/update/look", Ok(&["updates"])),
    ("get", "/api/update/fetch", Ok(&["updates"])),
    ("post", "/api/update/fetch", Ok(&["updates"])),
    ("get", "/api/images", Ok(&["drive", "images"])),
    ("post", "/api/images", Ok(&["images"])),
    ("get", "/api/card", Ok(&["drive", "images"])),
    ("post", "/api/card", Ok(&["everything"])),
    ("put", "/api/images/{name}", Ok(&["images"])),
    ("delete", "/api/images/{name}", Ok(&["images"])),
    // Keyboard, power and drive bring the screen with them.
    (
        "get",
        "/api/live",
        Ok(&["watch", "input", "power", "drive"]),
    ),
    // Last, because it ends the login.
    ("post", "/api/logout", Ok(&[])),
];

async fn try_all(c: &mut Client, who: &str, rights: Option<&str>) {
    for (method, path, may) in TABLE {
        let path = path.replace("{id}", "0").replace("{name}", "a.iso");
        let body = (*method != "get").then(|| json!({}));
        let (status, answer) = c.call(&method.to_uppercase(), &path, body).await;
        let error = answer["error"].as_str().unwrap_or_default();
        let expected = match (may, rights) {
            (Err(()), _) => None,
            (Ok(_), None) => Some((StatusCode::UNAUTHORIZED, "login")),
            (Ok(may), Some(r)) if may.is_empty() || may.contains(&r) => None,
            (Ok(_), Some(_)) => Some((StatusCode::FORBIDDEN, "rights")),
        };
        match expected {
            Some(e) => assert_eq!((status, error), e, "{who}: {method} {path}"),
            None => {
                let refused = ["login", "rights"].contains(&error);
                assert!(!refused, "{who}: {method} {path}: {status} {answer}");
                assert_ne!(status, StatusCode::METHOD_NOT_ALLOWED, "{method} {path}");
            }
        }
    }
}

/// Fails when somebody adds a request and does not write it into the table above.
#[tokio::test]
async fn every_request_against_every_permission() {
    let mut known: Vec<_> = API.iter().map(|(m, p, _)| (*m, *p)).collect();
    let mut table: Vec<_> = TABLE.iter().map(|(m, p, _)| (*m, *p)).collect();
    known.sort();
    table.sort();
    assert_eq!(known, table);
    let open = |(.., n): &&(&str, &str, Need)| *n == Need::Nothing;
    assert_eq!(API.iter().filter(open).count(), 5);

    let server = Server::start();
    let mut admin = server.owner().await;
    try_all(&mut server.client(), "nobody", None).await;
    let mut c = user(&mut admin, "none", &[]).await;
    try_all(&mut c, "none", Some("")).await;
    for (_, name) in Rights::NAMES {
        let mut c = user(&mut admin, name, &[name]).await;
        try_all(&mut c, name, Some(name)).await;
    }
    // All but one are not enough either.
    // `watch` cannot be missing, because the others bring it.
    for (_, missing) in Rights::NAMES.into_iter().filter(|(_, n)| *n != "watch") {
        let most = Rights::NAMES.iter().map(|(_, n)| *n);
        let most: Vec<_> = most.filter(|n| *n != missing).collect();
        let mut c = user(&mut admin, &format!("no {missing}"), &most).await;
        let r = c.call("GET", "/api/ssh", None).await;
        assert_eq!(r.0, StatusCode::FORBIDDEN, "{missing}");
    }
}

async fn change(admin: &mut Client, id: &str, change: Value) {
    let body = json!({ "change": change, "password": PASSWORD });
    let r = admin
        .call("POST", &format!("/api/users/{id}"), Some(body))
        .await;
    assert_eq!(r.0, StatusCode::OK, "{}", r.1);
}

async fn id(c: &mut Client) -> String {
    let state = c.call("GET", "/api/state", None).await.1;
    state["user"]["id"].as_str().unwrap().to_owned()
}

async fn picture(page: &mut Page) {
    let next =
        async { while !matches!(page.next().await.unwrap().unwrap(), Message::Binary(_)) {} };
    tokio::time::timeout(Duration::from_secs(10), next)
        .await
        .expect("a picture");
}

#[tokio::test]
async fn a_change_reaches_video_and_keys_at_once() {
    let server = Server::start();
    let mut admin = server.owner().await;
    let mut anna = user(&mut admin, "Anna", &["input", "images"]).await;
    let anna_id = id(&mut anna).await;
    let mut page = anna.page().await;
    has_control(&mut page).await;
    ask(&mut page, json!({ "type": "direct" })).await;
    picture(&mut page).await;
    page.send(Message::binary(vec![1, 0, 4, 0, 0, 0, 0, 0]))
        .await
        .unwrap();
    eventually("the key is down", || {
        server.record().contains("keyboard 00 04").then_some(())
    });
    server.output.wait("web: 1 watching");

    change(&mut admin, &anna_id, json!({ "rights": ["watch"] })).await;
    assert_eq!(closed(&mut page).await, 4004);
    eventually("the key is up", || {
        server.record().ends_with("release\n").then_some(())
    });
    server.output.wait("web: 0 watching");

    // The same login still watches, and nothing more.
    let mut page = anna.page().await;
    hears(&mut page, "no control", |v| v["mine"] == false).await;
    ask(&mut page, json!({ "type": "direct" })).await;
    picture(&mut page).await;
    let before = server.record();
    page.send(Message::binary(vec![1, 0, 5, 0, 0, 0, 0, 0]))
        .await
        .unwrap();
    assert_eq!(closed(&mut page).await, 4003);
    for m in [
        json!({ "type": "control" }),
        json!({ "type": "resume" }),
        json!({ "type": "press", "press": "short" }),
        json!({ "type": "insert", "name": "a.iso", "cd": true }),
        json!({ "type": "eject" }),
        json!({ "type": "quality", "quality": "slow" }),
    ] {
        let mut page = anna.page().await;
        ask(&mut page, m.clone()).await;
        assert_eq!(closed(&mut page).await, 4003, "{m}");
    }
    assert_eq!(server.record(), before);

    // Who has no control because it is not allowed, does not keep others from it.
    let mut watching = anna.page().await;
    let mut mine = admin.page().await;
    has_control(&mut mine).await;

    change(&mut admin, &anna_id, json!({ "enabled": false })).await;
    assert_eq!(closed(&mut watching).await, 4001);
    let (status, body) = anna.login_as("Anna", PASSWORD).await;
    assert_eq!(
        (status, &body["error"]),
        (StatusCode::FORBIDDEN, &json!("wrong"))
    );
    // The others did not notice.
    ask(&mut mine, json!({ "type": "direct" })).await;
    picture(&mut mine).await;
    let log = server.output.text();
    assert!(
        log.contains(r#""admin" changes the user "Anna": disabled"#),
        "{log}"
    );
    assert!(!log.contains(PASSWORD));
}

#[tokio::test]
async fn a_change_ends_an_upload_and_a_slow_request() {
    let server = Server::start();
    let mut admin = server.owner().await;
    let mut anna = user(&mut admin, "Anna", &["images", "settings"]).await;
    let anna_id = id(&mut anna).await;
    let about = json!({ "name": "a.img", "size": 5_000_000, "stamp": 7 });
    let r = anna.call("POST", "/api/images", Some(about)).await;
    assert_eq!(r.0, StatusCode::OK);

    /// Sends the start of a request, and the rest later.
    async fn slowly(
        c: &Client,
        what: &str,
        size: usize,
        start: &[u8],
    ) -> impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin {
        let mut s = c.connect().await;
        let head = format!(
            "{what} HTTP/1.1\r\nhost: {}\r\norigin: {}\r\ncookie: __Host-gluur={}\r\ncontent-type: application/json\r\ncontent-length: {size}\r\n\r\n",
            c.address,
            c.origin(),
            c.cookie.as_ref().unwrap(),
        );
        s.write_all(head.as_bytes()).await.unwrap();
        s.write_all(start).await.unwrap();
        s.flush().await.unwrap();
        s
    }
    let what = "PUT /api/images/a.img HTTP/1.1\r\nupload-offset: 0\r\nx-rest:";
    let mut upload = slowly(&anna, what, 5_000_000, &[1; 1_000_000]).await;
    let part = server.dir.0.join("web/images/a.img.part");
    eventually("some of it arrives", || {
        (std::fs::metadata(&part).ok()?.len() >= 500_000).then_some(())
    });
    let body = json!({ "name": "b.img", "size": 5, "stamp": 1 }).to_string();
    let (first, rest) = body.as_bytes().split_at(10);
    let mut slow = slowly(&anna, "POST /api/images", body.len(), first).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    change(&mut admin, &anna_id, json!({ "rights": ["settings"] })).await;
    let mut answer = [0; 12];
    // The upload has its answer although not everything was sent.
    let r = tokio::time::timeout(Duration::from_secs(5), upload.read_exact(&mut answer)).await;
    r.expect("an answer").unwrap();
    slow.write_all(rest).await.unwrap();
    slow.read_exact(&mut answer).await.unwrap();
    assert_eq!(&answer, b"HTTP/1.1 403");
    let all = admin.call("GET", "/api/images", None).await.1;
    assert_eq!(all["images"].as_array().unwrap().len(), 1, "{all}");
}

#[tokio::test]
async fn users_have_their_own_logins() {
    let server = Server::start();
    let mut admin = server.owner().await;
    let mut anna = user(&mut admin, "Anna", &["watch", "users"]).await;
    let admin_id = id(&mut admin).await;
    // Neither sees nor ends the logins of the other.
    let list = admin.call("GET", "/api/sessions", None).await.1;
    assert_eq!(list.as_array().unwrap().len(), 1);
    let path = format!("/api/sessions/{}", list[0]["id"].as_str().unwrap());
    let r = anna.call("DELETE", &path, None).await;
    assert_eq!(r.0, StatusCode::NOT_FOUND);
    // The own password, not that of the administrator.
    let new = |r: &[&str]| json!({ "name": "Ben", "rights": r, "secret": PASSWORD, "password": PASSWORD });
    for (body, status, word) in [
        (new(&["power"]), StatusCode::FORBIDDEN, "rights"),
        (new(&["users"]), StatusCode::FORBIDDEN, "rights"),
        (new(&["nonsense"]), StatusCode::UNPROCESSABLE_ENTITY, ""),
    ] {
        let r = anna.call("POST", "/api/users", Some(body)).await;
        let error = r.1["error"].as_str().unwrap_or_default();
        assert_eq!((r.0, error), (status, word));
    }
    let take = json!({ "change": { "secret": "stolen password" }, "password": PASSWORD });
    let path = format!("/api/users/{admin_id}");
    let r = anna.call("POST", &path, Some(take)).await;
    assert_eq!(r.1["error"], "rights");

    // A new password of one user leaves the others alone.
    let new = json!({ "old": PASSWORD, "new": "password of Anna" });
    let r = anna.call("POST", "/api/password", Some(new)).await;
    assert_eq!(r.0, StatusCode::OK);
    assert_eq!(
        admin.call("GET", "/api/users", None).await.0,
        StatusCode::OK
    );
    let r = admin.call("GET", "/api/users", None).await.1;
    let mine: Vec<_> = r.as_array().unwrap().iter().map(|u| &u["mine"]).collect();
    assert_eq!(mine, [&json!(true), &json!(true)]);
    let r = anna.call("GET", "/api/users", None).await.1;
    let mine: Vec<_> = r.as_array().unwrap().iter().map(|u| &u["mine"]).collect();
    assert_eq!(mine, [&json!(false), &json!(true)]);
    // Two users, so a name is needed.
    let mut c = server.client();
    assert_eq!(c.login(PASSWORD).await.0, StatusCode::FORBIDDEN);
    assert_eq!(c.login_as("ADMIN", PASSWORD).await.0, StatusCode::OK);
}

#[tokio::test]
async fn nobody_takes_all_places_and_an_administrator_always_gets_one() {
    let server = Server::start();
    let mut owner = server.owner().await;
    let anna = user(&mut owner, "Anna", &["watch"]).await;
    let ben = user(&mut owner, "Ben", &["watch"]).await;
    let mut pages = Vec::new();
    for c in [&anna, &ben] {
        for _ in 0..4 {
            pages.push(c.live(Some(&c.origin())).await.unwrap());
            // It has a place when it hears something.
            common::hears(pages.last_mut().unwrap(), "a place", |_| true).await;
        }
        // Not one more, also when there is room.
        let mut more = c.live(Some(&c.origin())).await.unwrap();
        assert_eq!(common::closed(&mut more).await, 4002);
    }
    // All 8 are taken.
    let mut page = owner.live(Some(&owner.origin())).await.unwrap();
    common::hears(&mut page, "a place", |_| true).await;
    assert_eq!(common::closed(&mut pages[0]).await, 4002);
    // Only one had to go, and there is still no room for others.
    common::hears(&mut pages[1], "still there", |_| true).await;
    let mut more = anna.live(Some(&anna.origin())).await.unwrap();
    assert_eq!(common::closed(&mut more).await, 4002);
}
