//! Images for the virtual drive: uploads, and who may put them into the drive.

mod common;

use std::time::Duration;

use common::{Server, a_moment, ask, eventually, has_control, hears, other, signal};
use gluur_client::Client;
use gluur_core::random::Random;
use http_body_util::Full;
use hyper::{Request, StatusCode};
use rustix::process::Signal;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// The start of a CD with this name, and then some numbers.
fn cd(label: &str, size: usize) -> Vec<u8> {
    let mut random = Random::new(1);
    let mut d: Vec<u8> = (0..size).map(|_| random.below(256) as u8).collect();
    d[16 * 2048 + 1..][..5].copy_from_slice(b"CD001");
    d[16 * 2048 + 40..][..32].copy_from_slice(format!("{label:32}").as_bytes());
    d
}

async fn begin(c: &mut Client, name: &str, size: usize) -> (StatusCode, Value) {
    let about = json!({ "name": name, "size": size, "stamp": 7 });
    c.call("POST", "/api/images", Some(about)).await
}

fn path(name: &str) -> String {
    format!("/api/images/{}", name.replace(' ', "%20"))
}

async fn part(c: &Client, name: &str, at: usize, data: &[u8]) -> (StatusCode, Value) {
    c.part(&path(name), at, data.to_vec()).await
}

async fn upload(c: &mut Client, name: &str, data: &[u8]) {
    let (status, r) = begin(c, name, data.len()).await;
    assert_eq!((status, &r["received"]), (StatusCode::OK, &json!(0)));
    let mut at = 0;
    for piece in data.chunks(3_000_000) {
        let (status, r) = part(c, name, at, piece).await;
        at += piece.len();
        assert_eq!((status, &r["received"]), (StatusCode::OK, &json!(at)));
        assert_eq!(r["done"], at == data.len());
    }
}

async fn images(c: &mut Client) -> Vec<(String, u64, u64)> {
    let (status, r) = c.call("GET", "/api/images", None).await;
    assert_eq!(status, StatusCode::OK);
    let all = r["images"].as_array().unwrap().iter();
    let number = |v: &Value| v.as_u64().unwrap();
    all.map(|i| {
        let name = i["name"].as_str().unwrap().to_owned();
        (name, number(&i["size"]), number(&i["received"]))
    })
    .collect()
}

fn file(server: &Server, name: &str) -> std::path::PathBuf {
    server.dir.0.join("web/images").join(name)
}

/// The head of an upload that says it has more than it sends.
async fn begins_a_part(
    c: &Client,
    name: &str,
    says: usize,
    sends: &[u8],
) -> impl AsyncWriteExt + AsyncReadExt + Unpin + use<> {
    let mut s = c.connect().await;
    let head = format!(
        "PUT {} HTTP/1.1\r\nHost: {}\r\nOrigin: {}\r\nCookie: __Host-gluur={}\r\nUpload-Offset: 0\r\nContent-Length: {says}\r\n\r\n",
        path(name),
        c.address,
        c.origin(),
        c.cookie.as_ref().unwrap(),
    );
    s.write_all(head.as_bytes()).await.unwrap();
    s.write_all(sends).await.unwrap();
    s.flush().await.unwrap();
    s
}

#[tokio::test]
async fn an_image_is_uploaded_inserted_and_ejected() {
    let mut server = Server::start();
    let mut c = server.owner().await;
    let data = cd("INSTALL ME", 10_000_001);
    upload(&mut c, "a disk.iso", &data).await;
    assert!(std::fs::read(file(&server, "a disk.iso")).unwrap() == data);
    assert_eq!(
        images(&mut c).await,
        [("a disk.iso".to_owned(), 10_000_001, 10_000_001)]
    );

    let mut page = c.page().await;
    has_control(&mut page).await;
    ask(
        &mut page,
        json!({ "type": "insert", "name": "a disk.iso", "cd": true }),
    )
    .await;
    hears(&mut page, "inserted", |v| {
        v["drive"]["inserted"] == "a disk.iso"
    })
    .await;
    assert_eq!(server.drive(), ["insert cd 10000001 INSTALL ME"]);
    let (status, r) = c.call("DELETE", &path("a disk.iso"), None).await;
    assert_eq!(
        (status, &r["error"]),
        (StatusCode::CONFLICT, &json!("inserted"))
    );

    // The computer may be in the middle of an installation, so the disk stays when the web role or the page goes.
    signal(&server, "web", Signal::KILL);
    drop(page);
    let mut page = {
        eventually("a new web role", || {
            let text = server.output.text();
            (text.matches("web: listening").count() == 2).then_some(())
        });
        // The simulation listens on any free port, so it is another one now.
        let address = server.output.wait("web: listening on https://");
        server.address = address.parse().unwrap();
        c = other(&server).await;
        c.page().await
    };
    hears(&mut page, "still inserted", |v| {
        v["mine"] == true && v["drive"]["inserted"] == "a disk.iso"
    })
    .await;
    assert_eq!(server.drive().len(), 1);

    ask(&mut page, json!({ "type": "eject" })).await;
    hears(&mut page, "ejected", |v| {
        v["drive"].is_object() && v["drive"]["inserted"].is_null()
    })
    .await;
    assert_eq!(server.drive().last().unwrap(), "eject");
    assert_eq!(
        c.call("DELETE", &path("a disk.iso"), None).await.0,
        StatusCode::OK
    );
    assert!(images(&mut c).await.is_empty());
}

#[tokio::test]
async fn the_disk_stays_when_the_drive_role_starts_again() {
    let server = Server::start();
    let mut c = server.owner().await;
    upload(&mut c, "a.img", b"some disk").await;
    let mut page = c.page().await;
    has_control(&mut page).await;
    let insert = json!({ "type": "insert", "name": "a.img", "cd": false });
    ask(&mut page, insert.clone()).await;
    hears(&mut page, "inserted", |v| v["drive"]["inserted"] == "a.img").await;
    signal(&server, "drive", Signal::KILL);
    hears(&mut page, "the role is gone", |v| v["drive"].is_null()).await;
    hears(&mut page, "still inserted", |v| {
        v["drive"]["inserted"] == "a.img" && v["drive"]["cd"] == false
    })
    .await;
    assert_eq!(server.drive().len(), 1);
    // The new one works too.
    ask(&mut page, json!({ "type": "eject" })).await;
    hears(&mut page, "empty", |v| {
        v["drive"].is_object() && v["drive"]["inserted"].is_null()
    })
    .await;
    ask(&mut page, insert).await;
    hears(&mut page, "inserted", |v| v["drive"]["inserted"] == "a.img").await;
    assert_eq!(server.drive().last().unwrap(), "insert disk 9 a.img");
}

#[tokio::test]
async fn an_upload_goes_on_after_the_connection_broke() {
    let server = Server::start();
    let mut c = server.owner().await;
    let data = cd("X", 3_000_000);
    begin(&mut c, "a.iso", data.len()).await;
    let s = begins_a_part(&c, "a.iso", data.len(), &data[..1_500_000]).await;
    eventually("some of it arrives", || {
        let m = std::fs::metadata(file(&server, "a.iso.part")).ok()?;
        (m.len() >= 1_000_000).then_some(())
    });
    // One at a time.
    assert_eq!(part(&c, "a.iso", 0, b"x").await.1["error"], "uploading");
    drop(s);
    let mut at = 0;
    for _ in 0..100 {
        let (status, r) = begin(&mut c, "a.iso", data.len()).await;
        if status == StatusCode::OK {
            at = r["received"].as_u64().unwrap() as usize;
            break;
        }
        assert_eq!(r["error"], "uploading");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!((1_000_000..=1_500_000).contains(&at), "{at}");
    // Only the next bytes fit, and only for the same file.
    assert_eq!(part(&c, "a.iso", at + 1, b"x").await.1["error"], "place");
    assert_eq!(begin(&mut c, "a.iso", 5).await.1["error"], "different");
    assert_eq!(part(&c, "a.iso", at, &data[at..]).await.1["done"], true);
    assert!(std::fs::read(file(&server, "a.iso")).unwrap() == data);
}

#[tokio::test]
async fn an_upload_ends_with_its_login() {
    let server = Server::start();
    let mut c = server.owner().await;
    begin(&mut c, "a.img", 5_000_000).await;
    let mut s = begins_a_part(&c, "a.img", 5_000_000, &[1; 1_000_000]).await;
    eventually("some of it arrives", || {
        let m = std::fs::metadata(file(&server, "a.img.part")).ok()?;
        (m.len() >= 500_000).then_some(())
    });
    c.call("POST", "/api/logout", Some(json!({}))).await;
    // The answer comes although not everything was sent.
    let mut answer = [0; 12];
    let r = tokio::time::timeout(Duration::from_secs(5), s.read_exact(&mut answer)).await;
    r.expect("an answer").unwrap();
    let _ = s.write_all(&[2; 1_000_000]).await;
    a_moment().await;
    let data = std::fs::read(file(&server, "a.img.part")).unwrap();
    assert!(data.len() <= 1_000_000 && data.iter().all(|b| *b == 1));
}

#[tokio::test]
async fn only_a_login_may_use_images_and_only_from_our_page() {
    let server = Server::start();
    let mut owner = server.owner().await;
    upload(&mut owner, "a.img", b"some disk").await;
    let mut c = server.client();
    assert_eq!(begin(&mut c, "b.img", 5).await.0, StatusCode::UNAUTHORIZED);
    for (method, path) in [("GET", "/api/images"), ("DELETE", "/api/images/a.img")] {
        assert_eq!(c.call(method, path, None).await.0, StatusCode::UNAUTHORIZED);
    }
    assert_eq!(part(&c, "a.img", 0, b"x").await.0, StatusCode::UNAUTHORIZED);
    for (method, path) in [
        ("POST", "/api/images"),
        ("PUT", "/api/images/a.img"),
        ("DELETE", "/api/images/a.img"),
    ] {
        let r = Request::builder()
            .method(method)
            .uri(path)
            .header("origin", "https://evil.example")
            .header("content-type", "application/json")
            .header("upload-offset", "0")
            .body(Full::from(r#"{"name":"b.img","size":5,"stamp":1}"#))
            .unwrap();
        assert_eq!(
            owner.send(r).await.status(),
            StatusCode::FORBIDDEN,
            "{method}"
        );
    }
    assert_eq!(images(&mut owner).await.len(), 1);
}

#[tokio::test]
async fn bad_uploads_leave_nothing_outside_their_place() {
    let server = Server::start();
    let mut c = server.owner().await;
    for name in [
        "../auth.toml",
        "../x.iso",
        "a/b.iso",
        ".iso",
        "a.txt",
        "a.iso.part",
        "\0.iso",
    ] {
        assert_eq!(begin(&mut c, name, 5).await.1["error"], "name", "{name:?}");
    }
    for name in [
        "..%2Fauth.toml",
        "%2e%2e%2fauth.toml",
        "a.iso.part",
        "%00.iso",
        "%ff.iso",
    ] {
        assert!(!part(&c, name, 0, b"x").await.0.is_success(), "{name}");
        let r = c.call("DELETE", &path(name), None).await;
        assert!(!r.0.is_success(), "{name}");
    }
    assert!(server.dir.0.join("web/auth.toml").exists());
    assert_eq!(begin(&mut c, "a.iso", 0).await.1["error"], "size");
    assert_eq!(begin(&mut c, "a.iso", 1 << 40).await.1["error"], "full");
    assert_eq!(part(&c, "a.iso", 0, b"x").await.1["error"], "gone");

    // More than was said, and more than one request may have.
    begin(&mut c, "a.iso", 5).await;
    assert_eq!(part(&c, "a.iso", 0, b"123456").await.1["error"], "size");
    begin(&mut c, "b.iso", 20_000_000).await;
    let r = part(&c, "b.iso", 0, &vec![0; 9_000_000]).await;
    assert_eq!(r.1["error"], "size");
    for (name, _, received) in images(&mut c).await {
        assert!(received <= 8 << 20, "{name}: {received}");
        assert_eq!(c.call("DELETE", &path(&name), None).await.0, StatusCode::OK);
    }
    let left = std::fs::read_dir(server.dir.0.join("web/images")).unwrap();
    assert_eq!(left.count(), 0);
}

#[tokio::test]
async fn only_the_page_with_control_uses_the_drive() {
    let server = Server::start();
    let mut c = server.owner().await;
    upload(&mut c, "a.img", b"some disk").await;
    upload(&mut c, "bad.iso", b"not a cd").await;
    let mut a = c.page().await;
    has_control(&mut a).await;
    let insert = |name: &str| {
        let cd = name.ends_with(".iso");
        json!({ "type": "insert", "name": name, "cd": cd })
    };
    let mut b = other(&server).await.page().await;
    hears(&mut b, "somebody else", |v| {
        v["taken"] == true && v["mine"] == false
    })
    .await;
    ask(&mut b, insert("a.img")).await;
    a_moment().await;
    assert_eq!(server.drive(), [""; 0]);

    ask(&mut a, insert("a.img")).await;
    hears(&mut b, "the others see it", |v| {
        v["drive"]["inserted"] == "a.img"
    })
    .await;
    for eject in [
        json!({ "type": "eject" }),
        json!({ "type": "eject", "force": true }),
    ] {
        ask(&mut b, eject).await;
    }
    a_moment().await;
    assert_eq!(server.drive().len(), 1);

    // The computer has locked the drive. Only a person who asks for that forces it, and not the next image.
    let locked = server.dir.0.join("sim/locked");
    std::fs::write(&locked, "").unwrap();
    ask(&mut a, json!({ "type": "eject" })).await;
    hears(&mut a, "locked", |v| {
        let d = &v["drive"];
        d["problem"] == "locked" && d["canForce"] == true && d["inserted"] == "a.img"
    })
    .await;
    ask(&mut a, insert("a.img")).await;
    a_moment().await;
    assert_eq!(server.drive().len(), 1);
    ask(&mut a, json!({ "type": "eject", "force": true })).await;
    hears(&mut a, "forced out", |v| {
        v["drive"]["inserted"].is_null() && v["drive"]["problem"].is_null()
    })
    .await;
    std::fs::remove_file(locked).unwrap();

    // An image that is none, and one that is not there. Neither harms anything.
    for name in ["bad.iso", "none.iso"] {
        ask(&mut a, insert(name)).await;
        hears(&mut a, name, |v| v["drive"]["problem"].is_string()).await;
        ask(&mut a, insert("a.img")).await;
        hears(&mut a, "inserted", |v| {
            v["drive"]["inserted"] == "a.img" && v["drive"]["problem"].is_null()
        })
        .await;
    }
    // A name that no page of ours sends ends the connection.
    ask(&mut a, insert("../auth.toml")).await;
    hears(&mut b, "the page is gone", |v| v["taken"] == false).await;
}
