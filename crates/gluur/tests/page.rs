//! How the files of the page are sent: one script, and gzip only for who takes it.

mod common;

use std::io::Write;
use std::process::{Command, Stdio};

use common::Server;
use gluur_client::Client;
use http_body_util::Full;
use hyper::body::Bytes;
use hyper::{Request, Response, StatusCode};

async fn ask(c: &Client, method: &str, path: &str, headers: &[(&str, &str)]) -> Response<Bytes> {
    let mut r = Request::builder().method(method).uri(path);
    for (name, value) in headers {
        r = r.header(*name, *value);
    }
    c.send(r.body(Full::default()).unwrap()).await
}

fn header<'a>(r: &'a Response<Bytes>, name: &str) -> Option<&'a str> {
    r.headers().get(name).map(|v| v.to_str().unwrap())
}

fn unpack(packed: &[u8]) -> Vec<u8> {
    let mut gzip = Command::new("gzip")
        .arg("-dc")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = gzip.stdin.take().unwrap();
    let packed = packed.to_vec();
    let feed = std::thread::spawn(move || input.write_all(&packed).unwrap());
    let done = gzip.wait_with_output().unwrap();
    feed.join().unwrap();
    assert!(done.status.success());
    done.stdout
}

#[tokio::test]
async fn the_page_is_sent_with_gzip_to_who_takes_it() {
    let server = Server::start();
    let c = server.client();
    for path in ["/", "/style.css", "/app.js"] {
        let plain = ask(&c, "GET", path, &[]).await;
        assert_eq!(plain.status(), StatusCode::OK, "{path}");
        let packed = ask(&c, "GET", path, &[("accept-encoding", "gzip, br")]).await;
        assert_eq!(header(&packed, "content-encoding"), Some("gzip"), "{path}");
        assert!(packed.body().len() < plain.body().len() / 2, "{path}");
        assert_eq!(unpack(packed.body()), plain.body().as_ref(), "{path}");
        let star = ask(&c, "GET", path, &[("accept-encoding", "*")]).await;
        assert_eq!(star.body(), packed.body(), "{path}");
        let no = ask(&c, "GET", path, &[("accept-encoding", "gzip;q=0")]).await;
        assert_eq!(no.body(), plain.body(), "{path}");

        assert_ne!(header(&plain, "etag"), header(&packed, "etag"), "{path}");
        assert_eq!(header(&plain, "content-encoding"), None, "{path}");
        assert_eq!(header(&no, "content-encoding"), None, "{path}");
        for (r, accept) in [(&plain, "identity"), (&packed, "gzip")] {
            assert_eq!(header(r, "vary"), Some("Accept-Encoding"), "{path}");
            assert_eq!(header(r, "cache-control"), Some("no-cache"), "{path}");
            assert!(header(r, "content-security-policy").is_some(), "{path}");
            let length = r.body().len().to_string();
            assert_eq!(header(r, "content-length"), Some(&*length), "{path}");

            // Only our own page may send this method.
            let origin = c.origin();
            let ours = [("accept-encoding", accept), ("origin", &*origin)];
            let head = ask(&c, "HEAD", path, &ours).await;
            assert_eq!(header(&head, "content-length"), Some(&*length), "{path}");
            assert_eq!(header(&head, "etag"), header(r, "etag"), "{path}");
            assert!(head.body().is_empty(), "{path}");

            let tag = header(r, "etag").unwrap();
            let have = [("accept-encoding", accept), ("if-none-match", tag)];
            let same = ask(&c, "GET", path, &have).await;
            assert_eq!(same.status(), StatusCode::NOT_MODIFIED, "{path}");
            assert_eq!(header(&same, "vary"), Some("Accept-Encoding"), "{path}");
            assert_eq!(header(&same, "etag"), Some(tag), "{path}");
            assert!(same.body().is_empty(), "{path}");
        }
        // The tag of one form is not good for the other.
        let tag = header(&plain, "etag").unwrap();
        let other = [("accept-encoding", "gzip"), ("if-none-match", tag)];
        assert_eq!(ask(&c, "GET", path, &other).await.status(), StatusCode::OK);
    }
}

#[tokio::test]
async fn answers_of_the_api_and_drawings_are_sent_as_they_are() {
    let server = Server::start();
    let c = server.client();
    for path in ["/api/state", "/api/sessions", "/icon.svg", "/nothing"] {
        let r = ask(&c, "GET", path, &[("accept-encoding", "gzip")]).await;
        assert_eq!(header(&r, "content-encoding"), None, "{path}");
    }
}

#[tokio::test]
async fn the_modules_are_not_served_one_by_one() {
    let server = Server::start();
    let c = server.client();
    let status = async |path| ask(&c, "GET", path, &[]).await.status();
    assert_eq!(status("/input.js").await, StatusCode::NOT_FOUND);
    assert_eq!(status("/source/app.js").await, StatusCode::NOT_FOUND);
    // Only a build for tests has them.
    let source = if cfg!(debug_assertions) {
        StatusCode::OK
    } else {
        StatusCode::NOT_FOUND
    };
    assert_eq!(status("/source/input.js").await, source);
}
