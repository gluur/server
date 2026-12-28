//! A person presses one button, and the device gets the new version from GitHub and installs it.

mod common;
#[path = "common/site.rs"]
mod site;
#[path = "common/updates.rs"]
mod updates;

use std::time::Duration;

use common::{eventually, user};
use gluur_client::Client;
use hyper::StatusCode;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use site::{Does, Files, STORE, Site, list};
use tokio::time::sleep;
use updates::Device;

/// Nobody looks by itself.
const HOUR: u32 = 3_600_000;
const NAME: &str = "gluur-sim-1.1.0.update";

/// The entry of the list for this file.
fn entry(version: &str, file: &[u8]) -> Value {
    let sum: String = Sha256::digest(file)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    json!({
        "kind": "system", "version": version, "server": "9.0.0", "boards": ["sim"],
        "file": { "name": NAME, "size": file.len(), "sha256": sum }
    })
}

fn good(version: &str) -> Vec<u8> {
    let parts = updates::parts(version, updates::program());
    updates::system(version, "9.0.0", "sim", parts, 0)
}

/// A site that has this file.
fn site(version: &str, file: Vec<u8>) -> Site {
    let site = Site::start(list(&json!([entry(version, &file)])));
    site.has(Files::new(file));
    site
}

/// With more than one user, each has to say who it is.
async fn admin(d: &Device) -> Client {
    let mut c = d.server.client();
    let r = c.login_as("admin", common::PASSWORD).await;
    assert_eq!(r.0, StatusCode::OK);
    c
}

async fn get(c: &mut Client, kind: &str, version: &str) -> (StatusCode, Value) {
    let what = json!({ "kind": kind, "version": version });
    c.call("POST", "/api/update/fetch", Some(what)).await
}

async fn now(c: &mut Client) -> Value {
    let (status, all) = c.call("GET", "/api/update/fetch", None).await;
    assert_eq!(status, StatusCode::OK);
    all["fetch"].clone()
}

/// Until it has come to this step.
async fn comes_to(c: &mut Client, step: &str) -> Value {
    for _ in 0..1200 {
        let is = now(c).await;
        if is["step"] == step {
            return is;
        }
        assert_ne!(is["step"], "failed", "{is}");
        sleep(Duration::from_millis(25)).await;
    }
    panic!("it has {} and not {step}", now(c).await);
}

async fn fails(c: &mut Client, version: &str) -> Value {
    let r = get(c, "system", version).await;
    assert_eq!(r.0, StatusCode::OK, "{}", r.1);
    for _ in 0..1200 {
        let is = now(c).await;
        if is["step"] == "failed" {
            return is["why"].clone();
        }
        assert_ne!(is["step"], "restart");
        sleep(Duration::from_millis(25)).await;
    }
    panic!("it has {}", now(c).await);
}

#[tokio::test]
async fn one_word_installs_the_new_system() {
    let site = site("1.1.0", good("1.1.0"));
    let mut d = Device::looking(&site.option(HOUR));
    let mut c = d.server.owner().await;
    assert_eq!(now(&mut c).await, Value::Null);
    let (status, is) = get(&mut c, "system", "1.1.0").await;
    let expected = json!({ "kind": "system", "version": "1.1.0", "step": "list", "percent": null, "why": null });
    assert_eq!((status, &is["fetch"]), (StatusCode::OK, &expected));
    comes_to(&mut c, "restart").await;
    d.restarts();
    let mut c = d.login().await;
    let (_, i) = c.call("GET", "/api/update", None).await;
    assert_eq!((&i["system"], &i["fetch"]), (&json!("1.1.0"), &Value::Null));
    d.says("start: this system works and stays", 1);

    // Three connections, and nobody hears anything about the device.
    let seen = site.seen().clone();
    let bare = |host: &str, path: &str| {
        format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n")
    };
    let file = format!("/gluur/gluur/releases/download/v1.1.0/{NAME}");
    let all = [
        bare("gluur.github.io", "/updates.json"),
        bare("github.com", &file),
        bare(STORE, "/x/y?sig=a%2Bb&z=1"),
    ];
    assert_eq!(seen.requests, all);
    assert_eq!(seen.connections, 3);
}

#[tokio::test]
async fn a_server_alone_comes_the_same_way() {
    let file = updates::update("9.0.1");
    let mut one = entry("9.0.1", &file);
    one["kind"] = json!("server");
    let site = Site::start(list(&json!([one])));
    site.has(Files::new(file));
    let d = Device::looking(&site.option(HOUR));
    let mut c = d.server.owner().await;
    assert_eq!(get(&mut c, "server", "9.0.1").await.0, StatusCode::OK);
    d.says("start: version 9.0.1, on trial", 1);
    d.says("start: version 9.0.1 works and stays", 1);
}

/// Whatever goes wrong on the way: the person hears why, the system that runs stays, and the next try works.
#[tokio::test]
async fn each_thing_that_can_fail_has_its_word_and_the_next_try_works() {
    let file = good("1.1.0");
    let other = good("1.0.5");
    let foreign = {
        let parts = updates::parts("1.1.0", b"x");
        updates::system("1.1.0", "9.0.0", "sim", parts, 2)
    };
    let mut changed = file.clone();
    *changed.last_mut().unwrap() ^= 1;
    let site = site("1.1.0", file.clone());
    let mut d = Device::looking(&site.option(HOUR));
    let mut c = d.server.owner().await;
    let right = list(&json!([entry("1.1.0", &file)]));
    let all = Files::new(file.clone());

    // The list.
    let mut bare = entry("1.1.0", &file);
    bare.as_object_mut().unwrap().remove("file");
    for (does, why) in [
        (Does::NoName, "name"),
        (Does::Silent, "network"),
        (Does::Stranger, "site"),
        (Does::OtherName, "site"),
        (list(&json!([])), "unlisted"),
        (list(&json!([entry("1.2.0", &file)])), "unlisted"),
        (list(&json!([bare])), "no-file"),
        (
            Does::Answer("HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nnull".into()),
            "site",
        ),
    ] {
        site.does(does.clone());
        assert_eq!(fails(&mut c, "1.1.0").await, why, "{does:?}");
    }
    site.does(right.clone());

    // The place of the file. A name that is not allowed is not even looked for.
    let to = |place: &str| {
        let first = format!("HTTP/1.1 302 Found\r\nLocation: {place}\r\nContent-Length: 0\r\n\r\n");
        Files {
            first,
            ..all.clone()
        }
    };
    for (files, why) in [
        (to("https://example.com/x"), "site"),
        (to("http://release-assets.githubusercontent.com/x"), "site"),
        (to("https://127.0.0.1/x"), "site"),
        (to("https://github.com/x"), "site"),
        (to("https://unknown.githubusercontent.com/x"), "name"),
        // The right name, but it leads into the network of the owner.
        (
            Files {
                address: [192, 168, 1, 1],
                ..all.clone()
            },
            "name",
        ),
        (
            Files {
                address: [10, 0, 0, 1],
                ..all.clone()
            },
            "name",
        ),
        (
            Files {
                address: [127, 0, 0, 2],
                ..all.clone()
            },
            "name",
        ),
        (
            Files {
                first: "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".into(),
                ..all.clone()
            },
            "gone",
        ),
        (
            Files {
                first: "HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n".into(),
                ..all.clone()
            },
            "site",
        ),
        // The second place may not lead to a third one.
        (
            Files {
                head: format!(
                    "HTTP/1.1 302 Found\r\nLocation: https://{STORE}/z\r\nContent-Length: {}\r\n\r\n",
                    file.len()
                ),
                ..all.clone()
            },
            "site",
        ),
    ] {
        site.has(files.clone());
        assert_eq!(
            fails(&mut c, "1.1.0").await,
            why,
            "{} {:?} {}",
            files.first,
            files.address,
            files.head
        );
    }
    let names = site.seen().names.clone();
    assert!(!names.iter().any(|n| n.contains("example")), "{names:?}");
    assert!(!site.seen().requests.iter().any(|r| r.contains("/z")));

    // The file.
    let as_listed = |data: &[u8]| Files::new(data.to_vec());
    let half = Files {
        data: file[..file.len() / 2].to_vec(),
        ..all.clone()
    };
    let almost = Files {
        data: file[..file.len() - 1].to_vec(),
        ..all.clone()
    };
    for (files, listed, why) in [
        (half, &file, "cut"),
        (almost, &file, "cut"),
        (as_listed(&file[..file.len() - 1]), &file, "size"),
        (as_listed(&[&file[..], b"x"].concat()), &file, "size"),
        (as_listed(&changed), &file, "sum"),
        // The list and the file agree, but nobody whom we trust signed it, or it is not what the list says.
        (as_listed(&changed), &changed, "damaged"),
        (as_listed(&foreign), &foreign, "signature"),
        (as_listed(&other), &other, "other-version"),
    ] {
        site.has(files);
        site.does(list(&json!([entry("1.1.0", listed)])));
        assert_eq!(fails(&mut c, "1.1.0").await, why);
    }
    // Nothing of that was started, and all the time there was one server.
    d.runs(1);
    let (_, i) = c.call("GET", "/api/update", None).await;
    assert_eq!(i["system"], "1.0.0");
    assert_eq!(i["fetch"]["why"], "other-version");

    site.does(right);
    site.has(all);
    assert_eq!(get(&mut c, "system", "1.1.0").await.0, StatusCode::OK);
    comes_to(&mut c, "restart").await;
    d.restarts();
    let mut c = d.login().await;
    let (_, i) = c.call("GET", "/api/update", None).await;
    assert_eq!(i["system"], "1.1.0");
}

#[tokio::test]
async fn an_older_version_cannot_come_this_way() {
    let site = site("1.0.0", good("1.0.0"));
    let d = Device::looking(&site.option(HOUR));
    let mut c = d.server.owner().await;
    for (kind, version) in [
        ("system", "1.0.0"),
        ("system", "0.9.0"),
        ("server", "0.0.1"),
    ] {
        let (status, is) = get(&mut c, kind, version).await;
        assert_eq!(
            (status, &is["error"]),
            (StatusCode::CONFLICT, &json!("old"))
        );
    }
    for (kind, version) in [
        ("system", ""),
        ("system", "1.1.0+3.g1"),
        ("system", "1.1.0/../x"),
        ("other", "1.1.0"),
        ("system 1.1.0", ""),
    ] {
        let status = get(&mut c, kind, version).await.0;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{kind} {version}");
    }
    assert_eq!(now(&mut c).await, Value::Null);
    let seen = site.seen().clone();
    assert_eq!((seen.questions, seen.connections), (0, 0));
}

#[tokio::test]
async fn only_one_at_a_time_and_only_for_who_may() {
    let file = good("1.1.0");
    let site = site("1.1.0", file.clone());
    let pause = Duration::from_millis(20);
    site.has(Files {
        pause,
        ..Files::new(file)
    });
    let mut d = Device::looking(&site.option(HOUR));
    let mut c = d.server.owner().await;
    let mut other = user(&mut c, "other", &["watch"]).await;
    let mut second = user(&mut c, "second", &["updates"]).await;
    assert_eq!(
        get(&mut other, "system", "1.1.0").await.0,
        StatusCode::FORBIDDEN
    );
    let r = other.call("GET", "/api/update/fetch", None).await;
    assert_eq!(r.0, StatusCode::FORBIDDEN);
    // Another site cannot press the button.
    let r = hyper::Request::builder()
        .method("POST")
        .uri("/api/update/fetch")
        .header("origin", "https://example.com")
        .header("content-type", "application/json");
    let body = json!({ "kind": "system", "version": "1.1.0" }).to_string();
    let body = http_body_util::Full::from(body);
    assert_eq!(
        c.send(r.body(body).unwrap()).await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(now(&mut c).await, Value::Null);

    assert_eq!(get(&mut c, "system", "1.1.0").await.0, StatusCode::OK);
    let is = comes_to(&mut c, "download").await;
    // The second one sees the same, and nothing begins again.
    let (status, same) = get(&mut second, "system", "1.1.0").await;
    assert_eq!(
        (status, &same["fetch"]["step"]),
        (StatusCode::OK, &json!("download"))
    );
    assert!(same["fetch"]["percent"].as_u64() >= is["percent"].as_u64());
    let (status, is) = get(&mut second, "system", "1.2.0").await;
    assert_eq!(
        (status, &is["error"]),
        (StatusCode::SERVICE_UNAVAILABLE, &json!("busy"))
    );
    // Nor can somebody send a file meanwhile.
    let password = json!({ "password": common::PASSWORD });
    let (_, p) = c.call("POST", "/api/update/permit", Some(password)).await;
    let r = hyper::Request::builder()
        .method("PUT")
        .uri("/api/update")
        .header("origin", c.origin())
        .header("update-permit", p["permit"].as_str().unwrap());
    let body = http_body_util::Full::from(b"x".to_vec());
    let status = c.send(r.body(body).unwrap()).await.status();
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    comes_to(&mut second, "restart").await;
    assert_eq!(site.seen().connections, 3);
    d.restarts();
    d.says("start: this system works and stays", 1);
}

/// The person logs out, or the power goes: it ends, the old system runs, and the page says why.
#[tokio::test]
async fn it_ends_with_the_session_and_with_the_power() {
    let file = good("1.1.0");
    let site = site("1.1.0", file.clone());
    let pause = Duration::from_millis(300);
    site.has(Files {
        pause,
        ..Files::new(file.clone())
    });
    let mut d = Device::looking(&site.option(HOUR));
    let mut c = d.server.owner().await;
    let mut second = user(&mut c, "second", &["updates"]).await;
    get(&mut second, "system", "1.1.0").await;
    comes_to(&mut c, "download").await;
    second.call("POST", "/api/logout", Some(json!({}))).await;
    eventually("the role ends", || {
        d.server.role("look").is_none().then_some(())
    });
    for _ in 0..100 {
        if now(&mut c).await["step"] == "failed" {
            break;
        }
        sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(now(&mut c).await["why"], "stopped");

    get(&mut c, "system", "1.1.0").await;
    comes_to(&mut c, "download").await;
    d.power_cut();
    let mut c = admin(&d).await;
    let is = now(&mut c).await;
    assert_eq!(
        (&is["step"], &is["why"], &is["version"]),
        (&json!("failed"), &json!("restart"), &json!("1.1.0"))
    );
    // It is said until the server starts again.
    d.power_cut();
    let mut c = admin(&d).await;
    assert_eq!(now(&mut c).await, Value::Null);
    site.has(Files::new(file));
    get(&mut c, "system", "1.1.0").await;
    comes_to(&mut c, "restart").await;
    d.restarts();
    d.says("start: this system works and stays", 1);
}

/// The device never holds more than a small part of the file, also when the one who stores it is slower than the network.
#[tokio::test]
async fn a_large_file_does_not_fill_the_memory() {
    let parts = updates::parts("1.1.0", updates::program());
    let [kernel, mut image] = parts;
    image.resize(image.len() + (40 << 20), 7);
    let file = updates::system("1.1.0", "9.0.0", "sim", [kernel, image], 0);
    let site = site("1.1.0", file);
    let d = Device::looking(&site.option(HOUR));
    let mut c = d.server.owner().await;
    let memory = |role: &str| -> Option<u64> {
        let id = d.server.role(role)?;
        let text = std::fs::read_to_string(format!("/proc/{id}/status")).ok()?;
        let line = text.lines().find(|l| l.starts_with("RssAnon:"))?.to_owned();
        line.split_whitespace().nth(1)?.parse().ok()
    };
    let before = memory("web").unwrap();
    get(&mut c, "system", "1.1.0").await;
    let (mut web, mut role) = (0, 0);
    loop {
        web = web.max(memory("web").unwrap_or(0));
        role = role.max(memory("look").unwrap_or(0));
        let is = now(&mut c).await;
        match is["step"].as_str().unwrap() {
            "restart" => break,
            // The simulated card may be too small for it. That says the same.
            "failed" => {
                assert_eq!(is["why"], "too-large");
                break;
            }
            _ => sleep(Duration::from_millis(5)).await,
        }
    }
    println!("web: {before} KB, then {web} KB; look: {role} KB");
    assert!(web < before + 6000 && role < 12000, "{before} {web} {role}");
}
