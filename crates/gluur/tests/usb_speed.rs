//! The speed of the USB device, with normal files instead of those of the kernel.

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use common::{Dir, Server, eventually, has_control};
use futures_util::SinkExt;
use gluur_client::Client;
use hyper::StatusCode;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

fn file(server: &Server, name: &str) -> PathBuf {
    server.dir.0.join("sim/usb").join(name)
}

fn read(server: &Server, name: &str) -> String {
    let text = fs::read_to_string(file(server, name)).unwrap();
    text.trim().to_owned()
}

fn stored(server: &Server) -> Option<String> {
    fs::read_to_string(server.dir.0.join("usb-speed")).ok()
}

/// What the kernel would have. `automatic`: a kernel that can begin slow and change to fast.
fn kernel(automatic: bool) -> Dir {
    let dir = Dir::new();
    let usb = dir.0.join("sim/usb");
    fs::create_dir_all(usb.join("udc/port")).unwrap();
    fs::write(usb.join("UDC"), "port\n").unwrap();
    fs::write(usb.join("max_speed"), "super-speed-plus\n").unwrap();
    fs::write(usb.join("udc/port/current_speed"), "high-speed\n").unwrap();
    if automatic {
        fs::write(usb.join("auto_speed"), "0\n").unwrap();
    }
    dir
}

async fn speed(c: &mut Client) -> Value {
    let (status, v) = c.call("GET", "/api/usb-speed", None).await;
    assert_eq!(status, StatusCode::OK);
    v
}

async fn choose(c: &mut Client, speed: &str) -> (StatusCode, Value) {
    let b = json!({ "speed": speed });
    c.call("POST", "/api/usb-speed", Some(b)).await
}

#[tokio::test]
async fn each_choice_reaches_the_kernel_and_the_keyboard_comes_back() {
    let mut server = Server::in_folder(kernel(true), &[]);
    let mut c = server.owner().await;
    // Nobody chose anything, as with the settings of an older server.
    assert_eq!(
        speed(&mut c).await,
        json!({ "possible": true, "automatic": true, "speed": "automatic", "mbit": 480 })
    );
    assert_eq!(
        (read(&server, "auto_speed").as_str(), stored(&server)),
        ("1", None)
    );

    let mut page = c.page().await;
    has_control(&mut page).await;
    for (name, limit, switch) in [
        ("compatible", "full-speed", "1"),
        ("fast", "super-speed-plus", "0"),
        ("automatic", "super-speed-plus", "1"),
    ] {
        let before = server.role("input");
        // A key is down when the device goes away.
        page.send(Message::binary(vec![1, 0, 4, 0, 0, 0, 0, 0]))
            .await
            .unwrap();
        eventually("the key", || {
            server.record().ends_with("keyboard 00 04\n").then_some(())
        });
        let (status, now) = choose(&mut c, name).await;
        assert_eq!((status, &now["speed"]), (StatusCode::OK, &json!(name)));
        assert_eq!(read(&server, "max_speed"), limit);
        assert_eq!(read(&server, "auto_speed"), switch);
        assert_eq!(read(&server, "UDC"), "port");
        assert_eq!(stored(&server), Some(format!("{name}\n")));
        // The old process had the files of the old keyboard open.
        eventually("another input role", || {
            server.role("input").filter(|r| Some(*r) != before)
        });
        assert!(server.record().ends_with("release\n"));
        has_control(&mut page).await;
    }
    page.send(Message::binary(vec![1, 0, 5, 0, 0, 0, 0, 0]))
        .await
        .unwrap();
    eventually("the keyboard works", || {
        server.record().ends_with("keyboard 00 05\n").then_some(())
    });

    // The same again: the computer does not lose its keyboard for that.
    let before = server.role("input");
    assert_eq!(choose(&mut c, "automatic").await.0, StatusCode::OK);
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    assert_eq!(server.role("input"), before);

    assert_eq!(choose(&mut c, "compatible").await.0, StatusCode::OK);
    // Another start of the device: the kernel has forgotten it.
    fs::write(file(&server, "max_speed"), "super-speed-plus\n").unwrap();
    server.restart(&[]);
    let mut c = common::other(&server).await;
    assert_eq!(speed(&mut c).await["speed"], "compatible");
    assert_eq!(read(&server, "max_speed"), "full-speed");
}

#[tokio::test]
async fn another_kernel_has_no_automatic() {
    let server = Server::in_folder(kernel(false), &[]);
    let mut c = server.owner().await;
    assert_eq!(
        speed(&mut c).await,
        json!({ "possible": true, "automatic": false, "speed": "fast", "mbit": 480 })
    );
    for bad in ["automatic", "slow", ""] {
        let r = choose(&mut c, bad).await;
        assert_eq!(r.0, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
    }
    assert_eq!(choose(&mut c, "compatible").await.0, StatusCode::OK);
    assert_eq!(read(&server, "max_speed"), "full-speed");
    assert!(!file(&server, "auto_speed").exists());
    // The page hears the speed that the computer uses then.
    fs::write(file(&server, "udc/port/current_speed"), "full-speed\n").unwrap();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while speed(&mut c).await["mbit"] != 12 {
        assert!(std::time::Instant::now() < end, "the new speed is not said");
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

#[tokio::test]
async fn without_a_device_or_its_limit_nobody_can_choose() {
    let old = kernel(true);
    fs::remove_file(old.0.join("sim/usb/max_speed")).unwrap();
    for server in [
        Server::with(&["--usb-id", "none"]),
        Server::in_folder(old, &[]),
    ] {
        let mut c = server.owner().await;
        assert_eq!(speed(&mut c).await, json!({ "possible": false }));
        assert_eq!(choose(&mut c, "fast").await.0, StatusCode::CONFLICT);
        assert_eq!(stored(&server), None);
    }
}

#[tokio::test]
async fn a_speed_that_cannot_be_set_changes_nothing() {
    let server = Server::in_folder(kernel(true), &[]);
    let mut c = server.owner().await;
    let limit = file(&server, "max_speed");
    fs::set_permissions(&limit, PermissionsExt::from_mode(0o444)).unwrap();
    let r = choose(&mut c, "compatible").await;
    assert_eq!(
        (r.0, &r.1["error"]),
        (StatusCode::BAD_GATEWAY, &json!("system"))
    );
    assert_eq!(speed(&mut c).await["speed"], "automatic");
    // As before: nobody chose anything.
    assert_eq!(stored(&server), None);
    assert_eq!(read(&server, "UDC"), "port", "the device is there again");
    let mut page = c.page().await;
    has_control(&mut page).await;
    // And when it works again, so does the choice.
    fs::set_permissions(&limit, PermissionsExt::from_mode(0o644)).unwrap();
    assert_eq!(choose(&mut c, "compatible").await.0, StatusCode::OK);
    assert_eq!(read(&server, "max_speed"), "full-speed");
}

#[tokio::test]
async fn an_input_role_that_hangs_does_not_stop_the_change() {
    let server = Server::in_folder(kernel(true), &[]);
    let mut c = server.owner().await;
    let mut page = c.page().await;
    has_control(&mut page).await;
    let hangs = common::signal(&server, "input", rustix::process::Signal::STOP);
    assert_eq!(choose(&mut c, "compatible").await.0, StatusCode::OK);
    assert_eq!(read(&server, "max_speed"), "full-speed");
    eventually("another input role", || {
        server.role("input").filter(|r| *r != hangs)
    });
    has_control(&mut page).await;
}
