//! The device looks for updates by itself, but only if somebody wants that.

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
use site::{Does, Site, list};
use tokio::time::sleep;
use updates::Device;

/// An hour in milliseconds. A day is then 6 to 9 seconds.
const HOUR: u32 = 300;

async fn look(c: &mut Client) -> Value {
    let (status, all) = c.call("GET", "/api/update", None).await;
    assert_eq!(status, StatusCode::OK);
    all["look"].clone()
}

async fn turn(c: &mut Client, on: bool) {
    let r = c
        .call("POST", "/api/update/look", Some(json!({ "on": on })))
        .await;
    assert_eq!((r.0, &r.1["on"]), (StatusCode::OK, &json!(on)));
}

/// Until this is there.
async fn finds(c: &mut Client, what: Value) {
    for _ in 0..200 {
        if look(c).await["found"] == what {
            return;
        }
        sleep(Duration::from_millis(50)).await;
    }
    panic!("it has {} and not {what}", look(c).await);
}

fn release(version: &str) -> Value {
    json!([
        { "kind": "system", "version": version, "server": "9.0.0", "boards": ["sim"] },
        { "kind": "system", "version": "8.0.0", "server": "9.0.0", "boards": ["nanokvm-cube"] },
    ])
}

fn found(version: &str) -> Value {
    json!([{ "kind": "system", "version": version, "server": "9.0.0" }])
}

/// What this server printed about it.
fn problems(d: &Device) -> usize {
    let text = d.server.output.text();
    text.lines().filter(|l| l.starts_with("look: ")).count()
}

#[tokio::test]
async fn while_it_is_off_the_device_asks_nobody() {
    let site = Site::start(list(&release("1.1.0")));
    let mut d = Device::looking(&site.option(HOUR));
    let mut c = d.server.owner().await;
    let off = json!({ "on": false, "worked": null, "found": [] });
    assert_eq!(look(&mut c).await, off);
    // More than a day.
    for _ in 0..100 {
        assert_eq!(d.server.role("look"), None);
        sleep(Duration::from_millis(100)).await;
    }
    let seen = site.seen().clone();
    assert_eq!((seen.questions, seen.connections), (0, 0));

    // Off again after it was on, also after a restart.
    site.does(Does::Silent);
    turn(&mut c, true).await;
    eventually("the role is there", || d.server.role("look"));
    turn(&mut c, false).await;
    site.does(list(&release("1.1.0")));
    turn(&mut c, true).await;
    finds(&mut c, found("1.1.0")).await;
    turn(&mut c, false).await;
    assert_eq!(look(&mut c).await, off);
    let before = site.seen().clone();
    sleep(Duration::from_secs(9)).await;
    d.server_cut();
    d.runs(1);
    let mut c = d.login().await;
    sleep(Duration::from_secs(9)).await;
    assert_eq!(look(&mut c).await, off);
    let after = site.seen().clone();
    assert_eq!(after.questions, before.questions);
    assert_eq!(after.connections, before.connections);
}

#[tokio::test]
async fn it_asks_once_a_day_and_says_nothing_about_itself() {
    let site = Site::start(list(&release("1.1.0")));
    let mut d = Device::looking(&site.option(HOUR));
    let mut c = d.server.owner().await;
    turn(&mut c, true).await;
    finds(&mut c, found("1.1.0")).await;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    let worked = look(&mut c).await["worked"].as_u64().unwrap();
    assert!(now.as_secs() - worked < 10);
    assert_eq!(site.seen().requests.len(), 1);
    eventually("the role ends", || {
        d.server.role("look").is_none().then_some(())
    });
    // The next day, and nobody has a page open.
    drop(c);
    site.does(list(&release("1.2.0")));
    sleep(Duration::from_secs(5)).await;
    assert_eq!(site.seen().requests.len(), 1, "too early");
    let mut c = d.login().await;
    finds(&mut c, found("1.2.0")).await;
    // After a restart it still knows that, and does not ask at once.
    d.server_cut();
    d.runs(1);
    let mut c = d.login().await;
    assert_eq!(look(&mut c).await["found"], found("1.2.0"));

    let seen = site.seen().clone();
    let bare = "GET /updates.json HTTP/1.1\r\nHost: gluur.github.io\r\nConnection: close\r\n\r\n";
    assert!(seen.requests.iter().all(|r| r == bare), "{seen:?}");
    assert_eq!(problems(&d), 0);
}

#[tokio::test]
async fn without_a_good_answer_it_is_quiet_and_tries_again() {
    let good = list(&release("1.1.0"));
    let Does::Answer(whole) = &good else {
        unreachable!()
    };
    let large = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: 70000\r\n\r\n{}",
        " ".repeat(70000)
    );
    let site = Site::start(Does::NoName);
    let d = Device::looking(&site.option(HOUR));
    let mut c = d.server.owner().await;
    turn(&mut c, true).await;
    let mut tries = 0;
    for bad in [
        Does::NoName,
        Does::Stranger,
        Does::OtherName,
        Does::Answer("HTTP/1.1 404 Not Found\r\nContent-Length: 2\r\n\r\n{}".into()),
        Does::Answer(
            "HTTP/1.1 302 Found\r\nLocation: https://gluur.github.io/x\r\nContent-Length: 0\r\n\r\n"
                .into(),
        ),
        Does::Answer(large),
        Does::Answer(whole[..whole.len() - 1].into()),
        Does::Answer("HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nnull".into()),
        Does::Answer("HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\n<html>".into()),
        Does::Answer(String::new()),
    ] {
        site.does(bad.clone());
        // The one that is going on may still have seen the last one.
        tries = problems(&d).max(tries) + 2;
        eventually(&format!("{bad:?}"), || (problems(&d) >= tries).then_some(()));
        let is = look(&mut c).await;
        assert_eq!(is, json!({ "on": true, "worked": null, "found": [] }));
    }
    site.does(good);
    finds(&mut c, found("1.1.0")).await;
    // It never went to another place, and the server never stopped.
    let paths = |r: &String| r.starts_with("GET /updates.json ");
    assert!(site.seen().requests.iter().all(paths));
    d.runs(1);
}

/// Nobody waits for a network that does not answer: not somebody who turns this off, and not the server when it ends.
#[tokio::test]
async fn a_look_that_hangs_ends_when_somebody_turns_it_off() {
    for hangs in [Does::Silent, Does::Hangs] {
        let site = Site::start(hangs.clone());
        let mut d = Device::looking(&site.option(HOUR));
        let mut c = d.server.owner().await;
        turn(&mut c, true).await;
        eventually("it asks", || {
            let s = site.seen();
            let n = if hangs == Does::Silent {
                s.questions
            } else {
                s.requests.len()
            };
            (n > 0).then_some(())
        });
        assert!(d.server.role("look").is_some());
        turn(&mut c, false).await;
        eventually("the role ends", || {
            d.server.role("look").is_none().then_some(())
        });
        turn(&mut c, true).await;
        eventually("it asks again", || d.server.role("look"));
        d.server.kill();
    }
}

#[tokio::test]
async fn a_certificate_for_another_name_does_not_count() {
    let site = Site::start(Does::OtherName);
    let d = Device::looking(&site.option_for_other_name(HOUR));
    let mut c = d.server.owner().await;
    turn(&mut c, true).await;
    eventually("it fails", || (problems(&d) >= 2).then_some(()));
    let seen = site.seen().clone();
    assert!(seen.connections > 0 && seen.requests.is_empty(), "{seen:?}");
}

#[tokio::test]
async fn only_somebody_who_may_install_updates_changes_it() {
    let site = Site::start(Does::Silent);
    let d = Device::looking(&site.option(HOUR));
    let mut owner = d.server.owner().await;
    let mut other = user(&mut owner, "other", &["watch"]).await;
    let on = Some(json!({ "on": true }));
    let r = other.call("POST", "/api/update/look", on.clone()).await;
    assert_eq!(r.0, StatusCode::FORBIDDEN);
    for bad in [json!({}), json!({ "on": 1 }), json!({ "on": true, "x": 1 })] {
        let r = owner.call("POST", "/api/update/look", Some(bad)).await;
        assert!(r.0.is_client_error());
    }
    assert_eq!(look(&mut owner).await["on"], false);
    // Where nothing can be installed, nobody looks.
    let plain = common::Server::start();
    let mut owner = plain.owner().await;
    let r = owner.call("POST", "/api/update/look", on).await;
    assert_eq!(r.0, StatusCode::CONFLICT);
}

/// The version after this one that is not a candidate: 0.1.0 for each build before it, and 0.1.1 for 0.1.0 itself.
fn release_after(this: &str) -> String {
    let (numbers, before) = this.split_once('-').unwrap_or((this, ""));
    let numbers = numbers.split('+').next().unwrap();
    if !before.is_empty() {
        return numbers.to_owned();
    }
    let (front, last) = numbers.rsplit_once('.').unwrap();
    format!("{front}.{}", last.parse::<u32>().unwrap() + 1)
}

/// From the list of the site to the installed release, first the whole system and then the server alone.
#[tokio::test]
async fn a_candidate_becomes_the_release_that_it_finds() {
    let new = release_after(&gluur_update::this().to_string());
    let all = |v: &str| {
        list(&json!([
            { "kind": "system", "version": v, "server": v, "boards": ["sim"] },
            { "kind": "server", "version": v, "boards": ["sim"] },
        ]))
    };
    let site = Site::start(all(&new));
    let mut d = Device::looking_with(&site.option(HOUR), &format!("{new}-rc.1"));
    let mut c = d.server.owner().await;
    turn(&mut c, true).await;
    let is = json!([{ "kind": "system", "version": new, "server": new }]);
    finds(&mut c, is).await;
    let program = updates::program();
    let parts = updates::parts(&new, program);
    let update = updates::system(&new, &new, "sim", parts, 0);
    assert_eq!(put(&mut c, update).await, StatusCode::OK);
    d.restarts();
    let mut c = d.login().await;
    let (_, i) = c.call("GET", "/api/update", None).await;
    assert_eq!((&i["system"], &i["trial"]), (&json!(new), &json!(true)));
    drop(c.page().await);
    d.says("start: this system works and stays", 1);

    // Then a server alone.
    let next = release_after(&new);
    site.does(list(
        &json!([{ "kind": "server", "version": next, "boards": ["sim"] }]),
    ));
    let is = json!([{ "kind": "server", "version": next, "server": next }]);
    finds(&mut c, is).await;
    let update = updates::signed(&next, "sim", program, 0);
    assert_eq!(put(&mut c, update).await, StatusCode::OK);
    d.says(&format!("start: version {next}, on trial"), 1);
}

async fn put(c: &mut Client, update: Vec<u8>) -> StatusCode {
    let password = json!({ "password": common::PASSWORD });
    let (_, body) = c.call("POST", "/api/update/permit", Some(password)).await;
    let r = hyper::Request::builder()
        .method("PUT")
        .uri("/api/update")
        .header("origin", c.origin())
        .header("update-permit", body["permit"].as_str().unwrap());
    let body = http_body_util::Full::from(update);
    c.send(r.body(body).unwrap()).await.status()
}
