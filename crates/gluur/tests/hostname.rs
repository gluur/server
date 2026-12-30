//! Another name for the device, with a program that stands for the system and announces it.

mod common;
#[path = "common/device.rs"]
mod device;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};

use common::{PASSWORD, Server, eventually};
use device::Device;
use gluur_client::Client;
use hyper::{Request, StatusCode};
use serde_json::{Value, json};

const DEFAULT: &str = "gluur-1a2b";

fn device() -> Device {
    Device::prepared(|dir| {
        fs::write(
            dir.join("gluur-hostname"),
            format!("default {DEFAULT}\nlater x\n"),
        )
        .unwrap()
    })
}

async fn shown(c: &mut Client) -> Value {
    let (status, v) = c.call("GET", "/api/hostname", None).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    v
}

/// Waits for what the system says.
async fn settled(c: &mut Client, used: &str) -> Value {
    for _ in 0..200 {
        let v = shown(c).await;
        if v["used"] == used {
            return v;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("not {used}: {}", shown(c).await);
}

async fn call_it(c: &mut Client, name: &str, password: &str) -> (StatusCode, Value) {
    let b = json!({ "name": name, "password": password });
    c.call("POST", "/api/hostname", Some(b)).await
}

/// The names in the certificate that a new connection gets, and its fingerprint.
fn certificate(server: &Server) -> (Vec<String>, String) {
    let at = server.address.to_string();
    let mut one = Command::new("openssl")
        .args(["s_client", "-connect", &at])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let out = Command::new("openssl")
        .args(["x509", "-noout", "-fingerprint", "-sha256", "-ext"])
        .arg("subjectAltName")
        .stdin(one.stdout.take().unwrap())
        .output()
        .unwrap();
    one.wait().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    let names = text.split(&[' ', ',', '\n'][..]);
    let names = names
        .filter_map(|w| w.strip_prefix("DNS:"))
        .map(str::to_owned);
    let print = text.lines().find(|l| l.contains("ingerprint=")).unwrap();
    (names.collect(), print.to_owned())
}

/// A request that changes nothing, as a browser sends it from this origin to this host.
async fn asks(c: &Client, host: &str, origin: &str) -> StatusCode {
    let r = Request::post("/api/login")
        .header("host", host)
        .header("origin", format!("https://{origin}"))
        .header("content-type", "application/json")
        .body(
            json!({ "name": "admin", "password": PASSWORD })
                .to_string()
                .into(),
        );
    c.send(r.unwrap()).await.status()
}

#[tokio::test]
async fn the_device_and_its_certificate_get_another_name() {
    let d = device();
    let mut c = d.server.owner().await;
    let v = settled(&mut c, &format!("{DEFAULT}.local")).await;
    assert_eq!(
        (&v["possible"], &v["name"], &v["default"], &v["settled"]),
        (&json!(true), &json!(""), &json!(DEFAULT), &json!(true))
    );
    assert!(!d.path("system/hostname").exists());
    let before = certificate(&d.server);

    for bad in [
        "-a",
        "a-",
        "a b",
        "a.b",
        "a_b",
        "\u{e9}",
        "a\nb",
        "$(x)",
        " a",
        "../a",
        &"a".repeat(64),
    ] {
        let r = call_it(&mut c, bad, PASSWORD).await;
        assert_eq!(
            (r.0, &r.1["error"]),
            (StatusCode::UNPROCESSABLE_ENTITY, &json!("hostname")),
            "{bad:?}"
        );
    }
    let r = call_it(&mut c, "kvm-1", "not my password").await;
    assert_eq!(
        (r.0, &r.1["error"]),
        (StatusCode::FORBIDDEN, &json!("wrong"))
    );
    let r = c
        .call("POST", "/api/hostname", Some(json!({ "name": "kvm-1" })))
        .await;
    assert_eq!(r.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(!d.path("system/hostname").exists());
    assert_eq!(certificate(&d.server), before);

    let r = call_it(&mut c, "KVM-1", PASSWORD).await;
    assert_eq!(r.0, StatusCode::OK, "{}", r.1);
    assert_eq!(
        (&r.1["name"], &r.1["used"], &r.1["settled"]),
        (&json!("KVM-1"), &json!("KVM-1.local"), &json!(true))
    );
    assert_eq!(d.read("system/hostname").as_deref(), Some("KVM-1\n"));
    let mode = fs::metadata(d.path("system/hostname"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o644);
    // It is there when the answer comes, so the link in the page leads to the right one.
    let after = certificate(&d.server);
    assert_eq!(
        after.0,
        [
            "gluur.local",
            "gluur",
            "gluur-1a2b",
            "gluur-1a2b.local",
            "kvm-1",
            "kvm-1.local"
        ]
    );
    assert_ne!(after.1, before.1);
    d.server
        .output
        .wait("web: \"admin\" calls the device KVM-1");

    // The password works under the new name, and the session of before goes on. A page of the old name cannot reach the new one.
    let port = d.server.address.port();
    let (new, old) = (
        format!("kvm-1.local:{port}"),
        format!("gluur-1a2b.local:{port}"),
    );
    assert_eq!(asks(&c, &new, &new).await, StatusCode::OK);
    assert_eq!(asks(&c, &new, &old).await, StatusCode::FORBIDDEN);
    assert_eq!(shown(&mut c).await["name"], "KVM-1");

    // The same name once more changes nothing.
    assert_eq!(call_it(&mut c, "kvm-1", PASSWORD).await.0, StatusCode::OK);
    assert_eq!(certificate(&d.server), after);

    // Somebody else has it.
    fs::write(d.path("taken"), "").unwrap();
    let r = call_it(&mut c, "desk", PASSWORD).await;
    assert_eq!(
        (&r.1["used"], &r.1["settled"]),
        (&json!("desk-2.local"), &json!(true))
    );
    let names = [
        "gluur.local",
        "gluur",
        "gluur-1a2b",
        "gluur-1a2b.local",
        "desk",
        "desk.local",
        "desk-2.local",
    ];
    assert_eq!(certificate(&d.server).0, names);
    // It counts on from a number that is there.
    let r = call_it(&mut c, "kvm-1", PASSWORD).await;
    assert_eq!(
        (&r.1["used"], &r.1["settled"]),
        (&json!("kvm-2.local"), &json!(true))
    );
    let names = [
        "gluur.local",
        "gluur",
        "gluur-1a2b",
        "gluur-1a2b.local",
        "kvm-1",
        "kvm-1.local",
        "kvm-2.local",
    ];
    assert_eq!(certificate(&d.server).0, names);
    fs::remove_file(d.path("taken")).unwrap();

    // Without a name it is the one of the device. The certificate has it already, so browsers keep their exception.
    let before = certificate(&d.server);
    let r = call_it(&mut c, "", PASSWORD).await;
    assert_eq!(
        (r.0, &r.1["name"], &r.1["used"]),
        (StatusCode::OK, &json!(""), &json!("gluur-1a2b.local"))
    );
    assert!(!d.path("system/hostname").exists());
    assert_eq!(certificate(&d.server), before);
    // The same after a restart.
    let mut d = d;
    d.restart();
    let mut c = common::other(&d.server).await;
    settled(&mut c, "gluur-1a2b.local").await;
    tokio::time::sleep(std::time::Duration::from_secs(12)).await;
    assert_eq!(certificate(&d.server), before);
}

#[tokio::test]
async fn only_an_administrator_may_do_it() {
    let d = device();
    let mut c = d.server.owner().await;
    let rights = [
        "watch", "input", "power", "drive", "images", "settings", "updates",
    ];
    let mut other = common::user(&mut c, "Anna", &rights).await;
    let r = other.call("GET", "/api/hostname", None).await;
    assert_eq!(
        (r.0, &r.1["error"]),
        (StatusCode::FORBIDDEN, &json!("rights"))
    );
    let r = call_it(&mut other, "kvm", PASSWORD).await;
    assert_eq!(
        (r.0, &r.1["error"]),
        (StatusCode::FORBIDDEN, &json!("rights"))
    );
    let r = call_it(&mut d.server.client(), "kvm", PASSWORD).await;
    assert_eq!(r.0, StatusCode::UNAUTHORIZED);
    assert!(!d.path("system/hostname").exists());
}

#[tokio::test]
async fn a_name_that_another_device_has_comes_into_the_certificate_by_itself() {
    let mut d = device();
    let mut c = d.server.owner().await;
    settled(&mut c, "gluur-1a2b.local").await;
    // A damaged name counts as none.
    fs::write(d.path("system/hostname"), "a b\n").unwrap();
    d.restart();
    let mut c = common::other(&d.server).await;
    assert_eq!(shown(&mut c).await["name"], "");

    let announce = |name: &str| {
        fs::write(d.path("name.new"), format!("{name}\n")).unwrap();
        fs::rename(d.path("name.new"), d.path("gluur-name")).unwrap();
    };
    let has = |name: &str| {
        eventually(&format!("a certificate for {name}"), || {
            let now = certificate(&d.server);
            now.0.iter().any(|n| n == name).then_some(now)
        })
    };
    announce("gluur-2.local");
    let two = has("gluur-2.local");
    d.server
        .output
        .wait("web: the device made a new certificate for gluur.local, ");
    // It comes back to its own name, which is in it already or comes once, and then nothing changes any more.
    announce("gluur-1a2b.local");
    let own = has("gluur-1a2b.local");
    assert!(
        own.0.iter().any(|n| n == "gluur-2.local"),
        "{two:?} {own:?}"
    );
    announce("gluur-2.local");
    tokio::time::sleep(std::time::Duration::from_secs(13)).await;
    assert_eq!(certificate(&d.server), own);

    // The same with a chosen name that ends with a number, when the system finds out only later.
    fs::write(d.path("announce"), "").unwrap();
    let r = call_it(&mut c, "kvm-1", PASSWORD).await;
    assert_eq!(
        (r.0, &r.1["used"], &r.1["settled"]),
        (StatusCode::OK, &json!(""), &json!(false))
    );
    let names = [
        "gluur.local",
        "gluur",
        "gluur-1a2b",
        "gluur-1a2b.local",
        "kvm-1",
        "kvm-1.local",
    ];
    assert_eq!(certificate(&d.server).0, names);
    announce("kvm-2.local");
    assert_eq!(settled(&mut c, "kvm-2.local").await["settled"], true);
    let now = has("kvm-2.local");
    assert_eq!(now.0[..6], names);
    assert_eq!(now.0.len(), 7);
}

#[tokio::test]
async fn the_system_may_not_know_this_or_fail() {
    // Raspberry Pi OS and older images: nothing is there.
    let plain = Server::start();
    let without = Device::new();
    for server in [&plain, &without.server] {
        let mut c = server.owner().await;
        assert_eq!(shown(&mut c).await, json!({ "possible": false }));
        let r = call_it(&mut c, "kvm", PASSWORD).await;
        assert_eq!(
            (r.0, &r.1["error"]),
            (StatusCode::CONFLICT, &json!("no-hostname"))
        );
    }
    assert!(!without.path("system/hostname").exists());

    let d = device();
    let mut c = d.server.owner().await;
    settled(&mut c, "gluur-1a2b.local").await;
    eventually("the program ran for root", || {
        let runs = d.runs();
        runs.last().is_some_and(|r| r.contains("$6$")).then_some(())
    });
    d.mode("fail");
    let r = call_it(&mut c, "kvm", PASSWORD).await;
    assert_eq!(
        (r.0, &r.1["error"]),
        (StatusCode::BAD_GATEWAY, &json!("system"))
    );
    // Nobody announces that name, so the certificate stays as it is.
    assert!(!certificate(&d.server).0.contains(&"kvm.local".to_owned()));
    d.mode("");
    let r = call_it(&mut c, "kvm", PASSWORD).await;
    assert_eq!((r.0, &r.1["used"]), (StatusCode::OK, &json!("kvm.local")));
}

#[tokio::test]
async fn the_card_and_the_page_store_the_same_name_and_the_last_one_counts() {
    let mut d = device();
    let mut c = d.server.owner().await;
    assert_eq!(
        call_it(&mut c, "from-page", PASSWORD).await.0,
        StatusCode::OK
    );
    d.server.kill();
    let card = "[device]\nhostname = \"from-card\"\n";
    assert_eq!(d.server.import(Some(card)), Some(0));
    d.restart();
    let mut c = common::other(&d.server).await;
    let v = settled(&mut c, "from-card.local").await;
    assert_eq!(v["name"], "from-card");
    assert_eq!(call_it(&mut c, "again", PASSWORD).await.0, StatusCode::OK);
    assert_eq!(d.read("system/hostname").as_deref(), Some("again\n"));
    // The next start without the file keeps it.
    d.server.kill();
    d.server.import(None);
    d.restart();
    let mut c = common::other(&d.server).await;
    assert_eq!(settled(&mut c, "again.local").await["name"], "again");
}

#[tokio::test]
async fn a_device_that_is_called_gluur_by_itself_finds_its_way_back() {
    let d =
        Device::prepared(|dir| fs::write(dir.join("gluur-hostname"), "default gluur\n").unwrap());
    let mut c = d.server.owner().await;
    let first = certificate(&d.server);
    assert_eq!(settled(&mut c, "gluur.local").await["default"], "gluur");
    // It is good from the start, so browsers do not warn again after an update.
    tokio::time::sleep(std::time::Duration::from_secs(12)).await;
    assert_eq!(certificate(&d.server), first);
    assert_eq!(call_it(&mut c, "kvm-1", PASSWORD).await.0, StatusCode::OK);
    let chosen = certificate(&d.server);
    assert_eq!(chosen.0, ["gluur.local", "gluur", "kvm-1", "kvm-1.local"]);
    let r = call_it(&mut c, "", PASSWORD).await;
    assert_eq!((r.0, &r.1["used"]), (StatusCode::OK, &json!("gluur.local")));
    assert_eq!(certificate(&d.server), chosen);
}

#[tokio::test]
async fn a_certificate_of_the_owner_stays_as_it_is() {
    let d = device();
    let mut c = d.server.owner().await;
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P384_SHA384).unwrap();
    let own = rcgen::CertificateParams::new(vec!["kvm.example.org".into()]).unwrap();
    let text = own.self_signed(&key).unwrap().pem() + &key.serialize_pem();
    let b = json!({ "text": text, "password": PASSWORD });
    let r = c.call("POST", "/api/certificate", Some(b)).await;
    assert_eq!(r.0, StatusCode::OK);
    let theirs = certificate(&d.server);
    assert_eq!(theirs.0, ["kvm.example.org"]);
    let r = call_it(&mut c, "desk", PASSWORD).await;
    assert_eq!(
        (r.0, &r.1["ownCertificate"]),
        (StatusCode::OK, &json!(true))
    );
    assert_eq!(certificate(&d.server), theirs);
    // Without it, the one of the device has the new name.
    let b = json!({ "password": PASSWORD });
    let r = c.call("POST", "/api/certificate/reset", Some(b)).await;
    assert_eq!(r.0, StatusCode::OK);
    assert_eq!(
        certificate(&d.server).0,
        [
            "gluur.local",
            "gluur",
            "gluur-1a2b",
            "gluur-1a2b.local",
            "desk",
            "desk.local"
        ]
    );
}
