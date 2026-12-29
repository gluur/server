//! The card as a USB drive, with a program that stands for the system.

mod common;
#[path = "common/device.rs"]
mod device;

use std::fs;
use std::os::unix::fs::PermissionsExt;

use common::{PASSWORD, Server, eventually};
use device::Device;
use gluur_client::Client;
use hyper::StatusCode;
use serde_json::{Value, json};

async fn drive(c: &mut Client) -> Value {
    let (status, v) = c.call("GET", "/api/usb-drive", None).await;
    assert_eq!(status, StatusCode::OK);
    v
}

async fn open(c: &mut Client, password: &str) -> (StatusCode, Value) {
    let b = json!({ "password": password });
    c.call("POST", "/api/usb-drive/open", Some(b)).await
}

#[tokio::test]
async fn a_device_without_it_shows_nothing() {
    let plain = Server::start();
    let device = Device::new();
    for server in [&plain, &device.server] {
        let mut c = server.owner().await;
        assert_eq!(drive(&mut c).await, json!({ "possible": false }));
        let b = json!({ "minutes": 5 });
        let r = c.call("POST", "/api/usb-drive", Some(b)).await;
        assert_eq!(r.0, StatusCode::CONFLICT);
        assert_eq!(open(&mut c, PASSWORD).await.0, StatusCode::CONFLICT);
    }
    assert!(!device.path("system/usb-drive-minutes").exists());
    assert!(!device.path("system/usb-drive-now").exists());
}

#[tokio::test]
async fn the_system_gets_the_time_and_the_wish() {
    let d = Device::prepared(|dir| fs::write(dir.join("gluur-usb-drive"), "minutes 5\n").unwrap());
    let mut c = d.server.owner().await;
    assert_eq!(
        drive(&mut c).await,
        json!({ "possible": true, "minutes": 5 })
    );

    let b = json!({ "minutes": 2 });
    let r = c.call("POST", "/api/usb-drive", Some(b)).await;
    assert_eq!(r.0, StatusCode::UNPROCESSABLE_ENTITY);
    let b = json!({ "minutes": 0 });
    let r = c.call("POST", "/api/usb-drive", Some(b)).await;
    assert_eq!(r.0, StatusCode::OK);
    assert_eq!(d.read("system/usb-drive-minutes").as_deref(), Some("0\n"));
    let file = fs::metadata(d.path("system/usb-drive-minutes")).unwrap();
    assert_eq!(file.permissions().mode() & 0o777, 0o600);
    assert_eq!(drive(&mut c).await["minutes"], 0);

    let r = open(&mut c, "not my password").await;
    assert_eq!(
        (r.0, &r.1["error"]),
        (StatusCode::FORBIDDEN, &json!("wrong"))
    );
    assert!(d.read("opened").is_none());
    assert_eq!(open(&mut c, PASSWORD).await.0, StatusCode::OK);
    eventually("the system took the wish", || d.read("opened"));
    assert_eq!(d.read("opened").as_deref(), Some("open\n"));
    d.server
        .output
        .wait("web: \"admin\" restarts the device with the card as a USB drive");
}
