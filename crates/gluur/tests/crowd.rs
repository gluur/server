//! Many connections that say nothing must not shut out the people who use the device.

mod common;

use std::time::{Duration, Instant};

use common::Server;
use gluur_client::{Client, Tls};
use hyper::StatusCode;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// A request with good headers and without the body that they promise.
async fn silent(from: &str, to: &Client, path: &str) -> Tls {
    let mut s = to.connect_from(from.parse().unwrap()).await.unwrap();
    let origin = to.origin();
    let host = origin.trim_start_matches("https://");
    let head = format!(
        "POST {path} HTTP/1.1\r\nHost: {host}\r\nOrigin: {origin}\r\nContent-Type: application/json\r\nContent-Length: 100\r\n\r\n"
    );
    s.write_all(head.as_bytes()).await.unwrap();
    s
}

async fn in_time<T>(what: &str, work: impl Future<Output = T>) -> T {
    let work = tokio::time::timeout(Duration::from_secs(8), work).await;
    work.unwrap_or_else(|_| panic!("{what} takes too long"))
}

/// Reads until the server ends the connection.
async fn answer(s: &mut Tls) -> String {
    let mut text = Vec::new();
    let _ = s.read_to_end(&mut text).await;
    String::from_utf8_lossy(&text).into()
}

#[tokio::test]
async fn connections_that_say_nothing_shut_nobody_out() {
    let server = Server::start();
    let mut owner = server.owner().await;
    let to = server.client();
    let (mut all, start) = (Vec::new(), Instant::now());
    for _ in 0..64 {
        all.push(in_time("a connection", silent("127.0.0.2", &to, "/api/login")).await);
    }
    let mut c = server.client();
    let r = in_time("a login", c.login(common::PASSWORD)).await;
    assert_eq!(r.0, StatusCode::OK);
    // One that is asked again and again and never ends, and one that answers with bits of a body.
    let mut slow = all.pop().unwrap();
    for _ in 0..4 {
        slow.write_all(b"{").await.unwrap();
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    // The first ones had to go for the others, and the last ones have 10 seconds.
    let text = answer(&mut slow).await;
    assert!(text.starts_with("HTTP/1.1 408 "), "{text:?}");
    let after = start.elapsed().as_secs();
    assert!((8..20).contains(&after), "{after} s");
    let early = answer(&mut all[0]).await;
    assert_eq!(early, "");
    // The same for a program and for somebody who is logged in.
    let r = in_time("the owner", owner.call("GET", "/api/sessions", None)).await;
    assert_eq!(r.0, StatusCode::OK);
}

#[tokio::test]
async fn connections_from_many_addresses_do_not_shut_out_who_was_logged_in() {
    let server = Server::start();
    let mut owner = server.owner().await;
    owner.call("GET", "/api/state", None).await;
    let to = server.client();
    let mut all = Vec::new();
    for n in 0..80 {
        let from = format!("127.0.1.{}", 1 + n);
        all.push(in_time("a connection", silent(&from, &to, "/api/login")).await);
        if n % 8 == 0 {
            let r = in_time("the owner", owner.call("GET", "/api/sessions", None)).await;
            assert_eq!(r.0, StatusCode::OK);
        }
    }
    let mut again = server.client();
    let r = in_time("a login", again.login(common::PASSWORD)).await;
    assert_eq!(r.0, StatusCode::OK);
}

/// Asking again and again over the same connections, without ever logging in, is no way round.
#[tokio::test]
async fn requests_without_a_login_keep_no_places() {
    let server = Server::start();
    drop(server.owner().await);
    let to = server.client();
    let ask = format!(
        "GET /api/state HTTP/1.1\r\nHost: {}\r\n\r\n",
        server.address
    );
    let mut all = Vec::new();
    for _ in 0..64 {
        let s = to.connect_from([127, 0, 0, 2].into());
        let mut s = in_time("a connection", s).await.unwrap();
        s.write_all(ask.as_bytes()).await.unwrap();
        all.push(s);
    }
    let mut open = 0;
    for s in &mut all {
        let _ = s.write_all(ask.as_bytes()).await;
        let mut text = vec![0; 4096];
        let (mut n, end) = (0, Instant::now() + Duration::from_secs(2));
        while Instant::now() < end {
            match tokio::time::timeout(Duration::from_millis(100), s.read(&mut text)).await {
                Ok(Ok(0) | Err(_)) => break,
                Ok(Ok(more)) => n += more,
                Err(_) => {
                    open += u32::from(n > 0);
                    break;
                }
            }
        }
    }
    assert_eq!(open, 8);
    let mut c = server.client();
    let r = in_time("a login", c.login(common::PASSWORD)).await;
    assert_eq!(r.0, StatusCode::OK);
}

/// Behind a proxy or NAT: people who are logged in go on while somebody else there takes all places without a login.
#[tokio::test]
async fn a_few_browsers_share_an_address_with_a_flood() {
    let server = Server::start();
    let owner = server.owner().await;
    let to = server.client();
    let mut all = Vec::new();
    let mut browsers = Vec::new();
    for _ in 0..3 {
        let mut c = server.client();
        let r = in_time("a login", c.login(common::PASSWORD)).await;
        assert_eq!(r.0, StatusCode::OK);
        browsers.push(c);
    }
    browsers.push(owner);
    for _ in 0..32 {
        all.push(in_time("a connection", silent("127.0.0.1", &to, "/api/login")).await);
    }
    for c in &mut browsers {
        let r = in_time("a browser", c.call("GET", "/api/sessions", None)).await;
        assert_eq!(r.0, StatusCode::OK);
    }
    // A second address gets in too.
    let r = login_from("127.0.0.2", &to, "admin", common::PASSWORD).await;
    assert!(r.starts_with("HTTP/1.1 200 "), "{r}");
}

/// An upload is no small request: it may take long, as long as something comes.
#[tokio::test]
async fn an_upload_over_a_slow_network_is_no_silent_connection() {
    let server = Server::start();
    let mut c = server.owner().await;
    let begin = json!({ "name": "a.iso", "size": 14, "stamp": 7 });
    let r = c.call("POST", "/api/images", Some(begin)).await;
    assert_eq!(r.0, StatusCode::OK, "{}", r.1);
    let mut s = c.connect().await;
    let head = format!(
        "PUT /api/images/a.iso HTTP/1.1\r\nHost: {0}\r\nOrigin: https://{0}\r\nCookie: __Host-gluur={1}\r\nUpload-Offset: 0\r\nContent-Length: 14\r\nConnection: close\r\n\r\n",
        server.address,
        c.cookie.as_ref().unwrap()
    );
    s.write_all(head.as_bytes()).await.unwrap();
    for _ in 0..14 {
        tokio::time::sleep(Duration::from_secs(1)).await;
        s.write_all(b"x").await.unwrap();
    }
    let text = answer(&mut s).await;
    assert!(text.starts_with("HTTP/1.1 200 "), "{text:?}");
}

#[tokio::test]
async fn there_is_no_http_2() {
    let server = Server::start();
    let out = std::process::Command::new("openssl")
        .args(["s_client", "-alpn", "h2,http/1.1", "-connect"])
        .arg(server.address.to_string())
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("BEGIN CERTIFICATE") && !text.contains("ALPN protocol: h2"),
        "{text}"
    );
}

/// A login from another address.
async fn login_from(from: &str, to: &Client, name: &str, password: &str) -> String {
    let mut s = to.connect_from(from.parse().unwrap()).await.unwrap();
    let origin = to.origin();
    let host = origin.trim_start_matches("https://");
    let body = json!({ "name": name, "password": password }).to_string();
    let head = format!(
        "POST /api/login HTTP/1.1\r\nHost: {host}\r\nOrigin: {origin}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    s.write_all(head.as_bytes()).await.unwrap();
    in_time("an answer", answer(&mut s)).await
}

#[tokio::test]
async fn guessing_from_many_addresses_gets_slow_but_not_for_the_owner() {
    let mut server = Server::start();
    drop(server.owner().await);
    let to = server.client();
    let (mut wrong, mut slow) = (0, 0);
    for n in 1..=20 {
        let from = format!("127.0.1.{n}");
        let r = login_from(&from, &to, "admin", "wrong password").await;
        wrong += u32::from(r.contains(r#""error":"wrong""#));
        slow += u32::from(r.starts_with("HTTP/1.1 429 ") && r.contains(r#""error":"guessed""#));
    }
    assert_eq!((wrong, slow), (10, 10));
    // The right password from a new address waits, and where the owner did the setup it does not.
    let r = login_from("127.0.2.1", &to, "admin", common::PASSWORD).await;
    assert!(r.contains(r#""error":"guessed""#), "{r}");
    assert_eq!(
        server.client().login(common::PASSWORD).await.0,
        StatusCode::OK
    );
    // The device still knows the address after a restart.
    server.restart(&[]);
    let to = server.client();
    for n in 1..=12 {
        login_from(&format!("127.0.1.{n}"), &to, "admin", "wrong password").await;
    }
    let r = login_from("127.0.2.1", &to, "admin", common::PASSWORD).await;
    assert!(r.contains(r#""error":"guessed""#), "{r}");
    assert_eq!(
        server.client().login(common::PASSWORD).await.0,
        StatusCode::OK
    );
}
