//! The memory card of a device with eMMC, with a program that stands for the system.

mod common;
#[path = "common/device.rs"]
mod device;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use common::{PASSWORD, Server};
use device::Device;
use gluur_client::Client;
use hyper::StatusCode;
use serde_json::{Value, json};

const ID: &str = "035344534433324780b1c2d3e4014a00";
const OTHER: &str = "1b534d454231515430b1c2d3e4014a00";

fn system_says(d: &Device, text: &str) {
    let new = d.path("gluur-data.new");
    fs::write(&new, text).unwrap();
    fs::rename(new, d.path("gluur-data")).unwrap();
}

async fn card(c: &mut Client) -> Value {
    let (status, v) = c.call("GET", "/api/card", None).await;
    assert_eq!(status, StatusCode::OK);
    v
}

async fn shows(c: &mut Client, name: &str, value: Value) -> Value {
    for _ in 0..100 {
        let now = card(c).await;
        if now[name] == value {
            return now;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("{name} never was {value}");
}

async fn wish(c: &mut Client, b: Value) -> (StatusCode, Value) {
    c.call("POST", "/api/card", Some(b)).await
}

#[tokio::test]
async fn without_a_word_from_the_system_there_is_no_card() {
    let server = Server::start();
    let mut c = server.owner().await;
    assert_eq!(card(&mut c).await, json!({ "possible": false }));
    let (status, v) = wish(&mut c, json!({ "erase": ID })).await;
    assert_eq!(
        (status, &v["error"]),
        (StatusCode::CONFLICT, &json!("other-card"))
    );
}

#[tokio::test]
async fn only_the_card_that_the_page_showed_is_erased() {
    let d = Device::new();
    let mut c = d.server.owner().await;
    let other = format!("on=device\ncard=other\nid={ID}\nsize=30436\ncontents=vfat HOLIDAY\n");
    system_says(&d, &other);
    let now = shows(&mut c, "slot", json!("other")).await;
    let is = json!({ "possible": true, "on": "device", "slot": "other", "id": ID, "size": 30436u64 << 20, "contents": "vfat HOLIDAY", "unseen": 0 });
    assert_eq!(now, is);

    let runs = d.runs().len();
    for bad in [
        json!({ "erase": OTHER }),
        json!({ "erase": "" }),
        json!({ "erase": "../x" }),
        json!({}),
    ] {
        let (status, v) = wish(&mut c, bad.clone()).await;
        assert_eq!(
            (status, &v["error"]),
            (StatusCode::CONFLICT, &json!("other-card")),
            "{bad}"
        );
    }
    assert_eq!((d.read("system/card"), d.runs().len()), (None, runs));

    for b in [
        json!({ "erase": ID }),
        json!({ "erase": ID, "password": "another password" }),
    ] {
        let (status, v) = wish(&mut c, b).await;
        assert_eq!(
            (status, &v["error"]),
            (StatusCode::FORBIDDEN, &json!("wrong"))
        );
    }
    assert_eq!((d.read("system/card"), d.runs().len()), (None, runs));

    let (status, _) = wish(&mut c, json!({ "erase": ID, "password": PASSWORD })).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(d.read("system/card"), Some(format!("erase {ID}\n")));
    let mode = fs::metadata(d.path("system/card")).unwrap().permissions();
    assert_eq!(mode.mode() & 0o7777, 0o600);
    assert_eq!(d.runs().len(), runs + 1);
}

#[tokio::test]
async fn a_card_with_images_is_never_erased() {
    let d = Device::new();
    let mut c = d.server.owner().await;
    for slot in ["used", "ready", "gone", "erasing", "none"] {
        system_says(&d, &format!("on=card\ncard={slot}\nid={ID}\nunseen=2\n"));
        assert_eq!(shows(&mut c, "slot", json!(slot)).await["unseen"], 2);
        let (status, _) = wish(&mut c, json!({ "erase": ID })).await;
        assert_eq!(status, StatusCode::CONFLICT, "{slot}");
        let (status, _) = wish(&mut c, json!({})).await;
        let restarts = ["ready", "gone"].contains(&slot);
        assert_eq!(status == StatusCode::OK, restarts, "{slot}");
        assert_eq!(d.read("system/card"), restarts.then(|| "restart\n".into()));
        let _ = fs::remove_file(d.path("system/card"));
    }
}

#[tokio::test]
async fn a_damaged_file_of_the_system_counts_as_nothing() {
    let d = Device::new();
    let mut c = d.server.owner().await;
    system_says(&d, "on=device\ncard=none\n");
    shows(&mut c, "possible", json!(true)).await;
    system_says(&d, "on=device\ncard=what\n");
    shows(&mut c, "possible", json!(false)).await;
}
