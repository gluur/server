//! Plain HTTP only leads to the page.

mod common;

use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};

use common::Server;
use hyper::StatusCode;

fn plain(server: &Server) -> String {
    let line = server.output.wait("web: http://");
    line.split(' ').next().unwrap().to_owned()
}

fn ask(at: &str, request: &str) -> String {
    let mut s = TcpStream::connect(at).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(15))).unwrap();
    s.write_all(request.as_bytes()).unwrap();
    let mut answer = String::new();
    let _ = s.read_to_string(&mut answer);
    answer.to_lowercase()
}

#[tokio::test]
async fn every_request_gets_only_the_way_to_the_page() {
    let server = Server::with(&["--http-port", "0"]);
    let at = plain(&server);
    let port = server.address.port();
    for (start, host, to) in [
        (
            "GET /",
            "gluur.local",
            format!("https://gluur.local:{port}/"),
        ),
        (
            "GET /a?b=c",
            "192.0.2.7:80",
            format!("https://192.0.2.7:{port}/a?b=c"),
        ),
        (
            "POST /api/login",
            "kvm",
            format!("https://kvm:{port}/api/login"),
        ),
        (
            "GET /api/live",
            "kvm",
            format!("https://kvm:{port}/api/live"),
        ),
    ] {
        let more = "Upgrade: websocket\r\nConnection: upgrade\r\nCookie: a=b\r\nContent-Length: 0";
        let a = ask(
            &at,
            &format!("{start} HTTP/1.1\r\nHost: {host}\r\n{more}\r\n\r\n"),
        );
        assert!(a.starts_with("http/1.1 307 "), "{a}");
        assert!(a.contains(&format!("\r\nlocation: {to}\r\n")), "{a}");
        assert!(
            !a.contains("cookie") && !a.contains("strict-transport"),
            "{a}"
        );
        assert!(a.ends_with("\r\n\r\n"), "no text: {a}");
    }
    for bad in [
        "Host: a b\r\n",
        "Host: a\r\nHost: b\r\n",
        "Host: a/b\r\n",
        "",
    ] {
        let a = ask(&at, &format!("GET / HTTP/1.1\r\n{bad}\r\n"));
        assert!(
            a.starts_with("http/1.1 400 ") && !a.contains("location"),
            "{a}"
        );
    }
    let long = "x".repeat(40_000);
    let a = ask(&at, &format!("GET /{long} HTTP/1.1\r\nHost: a\r\n\r\n"));
    assert!(!a.contains("location"), "{a}");
}

/// Another web server on the same computer.
#[tokio::test]
async fn a_port_in_use_is_no_fault() {
    let other = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = other.local_addr().unwrap().port().to_string();
    let server = Server::with(&["--http-port", &port]);
    let mut c = server.owner().await;
    assert_eq!(c.call("GET", "/api/update", None).await.0, StatusCode::OK);
    let text = server.output.text();
    let line = format!("web: nothing leads from HTTP to HTTPS, port {port}");
    assert_eq!(text.matches(&line).count(), 1, "{text}");
}

/// Who holds all its connections takes none from the page, and only for a while.
#[tokio::test]
async fn many_slow_connections_do_not_hold_up_the_page() {
    let server = Server::with(&["--http-port", "0"]);
    let at = plain(&server);
    let slow: Vec<_> = (0..200)
        .filter_map(|_| {
            let mut s =
                TcpStream::connect_timeout(&at.parse().unwrap(), Duration::from_millis(200))
                    .ok()?;
            s.write_all(b"GET / HTTP/1.1\r\nHost:").ok()?;
            Some(s)
        })
        .collect();
    assert!(slow.len() > 16);
    let start = Instant::now();
    let mut c = server.owner().await;
    assert_eq!(c.call("GET", "/api/update", None).await.0, StatusCode::OK);
    assert!(start.elapsed() < Duration::from_secs(5));
    let mut first = &slow[0];
    first
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    let end = first.read(&mut [0; 9]);
    let kept =
        matches!(&end, Err(e) if [ErrorKind::WouldBlock, ErrorKind::TimedOut].contains(&e.kind()));
    assert!(!kept, "it was not closed");
    drop(slow);
    let a = ask(&at, "GET / HTTP/1.1\r\nHost: a\r\n\r\n");
    assert!(a.starts_with("http/1.1 307 "), "{a}");
}

/// Some programs say everything, close their side and then wait for the answer.
#[tokio::test]
async fn a_client_that_has_nothing_more_to_say_gets_its_answer() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let server = Server::with(&["--http-port", "0"]);
    let at = plain(&server);
    let ask = b"GET /x HTTP/1.0\r\nHost: kvm\r\n\r\n";
    let (mut plain, mut safe) = (0, 0);
    for _ in 0..50 {
        let mut s = tokio::net::TcpStream::connect(&at).await.unwrap();
        // The end comes in the same packet as the request, so the server sees both at once.
        rustix::net::sockopt::set_tcp_cork(&s, true).unwrap();
        s.write_all(ask).await.unwrap();
        s.shutdown().await.unwrap();
        let mut text = String::new();
        let _ = s.read_to_string(&mut text).await;
        plain += u32::from(text.starts_with("HTTP/1.0 307 ") && text.contains("https://kvm"));
        let mut s = server.client().connect().await;
        s.write_all(ask).await.unwrap();
        s.shutdown().await.unwrap();
        let mut text = String::new();
        let _ = s.read_to_string(&mut text).await;
        safe += u32::from(text.starts_with("HTTP/1.0 404 "));
    }
    assert_eq!((plain, safe), (50, 50));
}
