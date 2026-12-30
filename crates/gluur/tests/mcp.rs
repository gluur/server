//! Programs that use the computer with a token, through the Model Context Protocol.

mod common;

use std::time::{Duration, Instant};

use base64::Engine;
use base64::prelude::BASE64_STANDARD as BASE64;
use common::{PASSWORD, Server, a_moment, ask, eventually, has_control, hears, user};
use gluur_client::Client;
use http_body_util::Full;
use hyper::{Request, StatusCode};
use serde_json::{Value, json};

const MODERN: &str = "2026-07-28";

/// A program with a token.
struct Program {
    client: Client,
    token: String,
}

async fn turn(c: &mut Client, on: bool) {
    let body = json!({ "on": on, "password": PASSWORD });
    let r = c.call("POST", "/api/mcp", Some(body)).await;
    assert_eq!(r.0, StatusCode::OK, "{}", r.1);
}

async fn make(c: &mut Client, name: &str, days: Option<u32>) -> (StatusCode, Value) {
    let body = json!({ "name": name, "days": days, "password": PASSWORD });
    c.call("POST", "/api/tokens", Some(body)).await
}

async fn program(c: &mut Client, name: &str) -> Program {
    let (status, r) = make(c, name, None).await;
    assert_eq!(status, StatusCode::OK, "{r}");
    let token = r["token"].as_str().unwrap().to_owned();
    assert!(token.starts_with("gluur_") && token.len() == 70);
    let client = Client {
        address: c.address,
        cookie: None,
    };
    Program { client, token }
}

impl Program {
    async fn raw(
        &self,
        method: &str,
        headers: &[(&str, &str)],
        body: &str,
    ) -> hyper::Response<hyper::body::Bytes> {
        let mut r = Request::builder()
            .method(method)
            .uri("/mcp")
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream");
        if !self.token.is_empty() {
            r = r.header("authorization", format!("Bearer {}", self.token));
        }
        for (name, v) in headers {
            r = r.header(*name, *v);
        }
        let r = r.body(Full::from(body.to_owned())).unwrap();
        self.client.send(r).await
    }

    async fn ask(
        &self,
        headers: &[(&str, &str)],
        method: &str,
        params: Value,
    ) -> (StatusCode, Value) {
        let body = json!({ "jsonrpc": "2.0", "id": 7, "method": method, "params": params });
        let r = self.raw("POST", headers, &body.to_string()).await;
        let body = serde_json::from_slice(r.body()).unwrap_or(Value::Null);
        (r.status(), body)
    }

    async fn status(&self) -> StatusCode {
        self.ask(&[], "tools/list", json!({})).await.0
    }

    /// What a tool says.
    async fn call(&self, name: &str, arguments: Value) -> Value {
        let params = json!({ "name": name, "arguments": arguments });
        let (status, r) = self.ask(&[], "tools/call", params).await;
        assert_eq!(status, StatusCode::OK, "{name}: {r}");
        r
    }

    /// The text of a tool that worked.
    async fn does(&self, name: &str, arguments: Value) -> String {
        let r = self.call(name, arguments).await["result"].take();
        assert_eq!(r["isError"], false, "{name}: {r}");
        let text = r["content"].as_array().unwrap().last().unwrap()["text"].as_str();
        text.unwrap().to_owned()
    }

    /// The text of a tool that did not.
    async fn fails(&self, name: &str, arguments: Value) -> String {
        let r = self.call(name, arguments).await["result"].take();
        assert_eq!(r["isError"], true, "{name}: {r}");
        r["content"][0]["text"].as_str().unwrap().to_owned()
    }

    async fn looks(&self) -> Value {
        serde_json::from_str(&self.does("status", json!({})).await).unwrap()
    }

    /// Width, height and colours of a picture.
    async fn sees(&self, arguments: Value) -> (usize, usize, Vec<u8>) {
        let r = self.call("screenshot", arguments).await;
        let image = &r["result"]["content"][0];
        assert_eq!(image["mimeType"], "image/jpeg", "{r}");
        let data = BASE64.decode(image["data"].as_str().unwrap()).unwrap();
        if let Some(folder) = std::env::var_os("GLUUR_PICTURES") {
            let name = format!("agent-{}.jpg", data.len());
            std::fs::write(std::path::Path::new(&folder).join(name), &data).unwrap();
        }
        let mut d = jpeg_decoder::Decoder::new(&data[..]);
        let pixels = d.decode().unwrap();
        let i = d.info().unwrap();
        (i.width.into(), i.height.into(), pixels)
    }
}

async fn begin() -> (Server, Client, Program) {
    let server = Server::start();
    let mut c = server.owner().await;
    turn(&mut c, true).await;
    let p = program(&mut c, "Claude").await;
    (server, c, p)
}

#[tokio::test]
async fn only_a_good_token_opens_it_and_only_when_it_is_on() {
    let mut server = Server::start();
    let mut c = server.owner().await;
    let mut p = program(&mut c, "Claude").await;
    assert_eq!(p.status().await, StatusCode::NOT_FOUND, "off at first");
    let wrong = json!({ "on": true, "password": "not the password" });
    let r = c.call("POST", "/api/mcp", Some(wrong)).await;
    assert_eq!(r.1["error"], "wrong");
    turn(&mut c, true).await;
    assert_eq!(p.status().await, StatusCode::OK);

    // The token does nothing else, and a login of a browser does nothing here.
    let request = |path: &str| {
        let r = Request::builder().uri(path);
        let r = r.header("authorization", format!("Bearer {}", p.token));
        r.body(Full::default()).unwrap()
    };
    let r = p.client.send(request("/api/sessions")).await;
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    let browser = Program {
        client: c.clone(),
        token: String::new(),
    };
    let r = browser.raw("POST", &[], "{}").await;
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(r.headers()["www-authenticate"], "Bearer");
    for bad in [
        "gluur_",
        "x",
        &p.token[6..],
        &p.token[..69],
        &format!("gluur_{}", "0".repeat(64)),
    ] {
        let stranger = Program {
            client: p.client.clone(),
            token: bad.to_owned(),
        };
        assert_eq!(stranger.status().await, StatusCode::UNAUTHORIZED, "{bad}");
    }

    // A page of somebody else, in a browser that would even know the token.
    let list = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
    for origin in ["https://example.org", "null", "http://127.0.0.1"] {
        let r = p.raw("POST", &[("origin", origin)], list).await;
        assert_eq!(r.status(), StatusCode::FORBIDDEN, "{origin}");
    }
    let own = c.origin();
    let r = p.raw("POST", &[("origin", &own)], list).await;
    assert_eq!(r.status(), StatusCode::OK);
    for method in ["GET", "DELETE", "PUT"] {
        let r = p.raw(method, &[], "").await;
        assert_eq!(r.status(), StatusCode::METHOD_NOT_ALLOWED, "{method}");
    }
    let r = p.raw("POST", &[], &" ".repeat(70_000)).await;
    assert_eq!(r.status(), StatusCode::PAYLOAD_TOO_LARGE);

    // Both the switch and the token stay, and the file has no token in it.
    let log = server.output.text();
    assert_eq!(log.matches("without a good token").count(), 1, "{log}");
    let text = std::fs::read_to_string(server.dir.0.join("web/auth.toml")).unwrap();
    assert!(!text.contains(&p.token[6..]), "{text}");
    server.restart(&[]);
    (p.client.address, c.address) = (server.address, server.address);
    assert_eq!(p.status().await, StatusCode::OK);
    assert_eq!(c.login(PASSWORD).await.0, StatusCode::OK);
    turn(&mut c, false).await;
    assert_eq!(p.status().await, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn tokens_are_made_listed_and_removed_and_they_end() {
    let (mut server, mut c, mut p) = begin().await;
    for (name, days, error) in [
        ("claude", None, "taken"),
        ("", None, "user-name"),
        ("a\nb", None, "user-name"),
        ("zero", Some(0), "state"),
        ("long", Some(4000), "state"),
    ] {
        assert_eq!(make(&mut c, name, days).await.1["error"], error, "{name}");
    }
    let body = json!({ "name": "a", "days": 1, "password": "not the password" });
    let r = c.call("POST", "/api/tokens", Some(body)).await;
    assert_eq!(r.1["error"], "wrong");
    // Forgetting the end is no way to a token without one.
    let body = json!({ "name": "a", "password": PASSWORD });
    let r = c.call("POST", "/api/tokens", Some(body)).await;
    assert!(r.0.is_client_error());

    let (status, short) = make(&mut c, "Short", Some(1)).await;
    assert_eq!(status, StatusCode::OK);
    let mut short = Program {
        client: p.client.clone(),
        token: short["token"].as_str().unwrap().to_owned(),
    };
    assert_eq!(short.status().await, StatusCode::OK);
    let list = c.call("GET", "/api/tokens", None).await.1;
    assert_eq!(list["on"], true);
    let (a, b) = (&list["tokens"][0], &list["tokens"][1]);
    assert_eq!(
        (&a["name"], &a["expires"]),
        (&json!("Claude"), &Value::Null)
    );
    let day = b["expires"].as_u64().unwrap() - b["created"].as_u64().unwrap();
    assert_eq!((&b["name"], day), (&json!("Short"), 24 * 3600));
    assert_eq!((&a["used"], &b["used"]), (&Value::Null, &json!(0)));
    assert!(!list.to_string().contains("hash"), "{list}");
    let trust = &list["trust"];
    let about = c.call("GET", "/api/certificate", None).await.1;
    assert_eq!(trust["from"], "device");
    assert_eq!(trust["fingerprint"], about["fingerprint"]);
    assert_eq!(trust["names"], about["about"]["names"]);
    // Only the certificate. The file on the device has the key too.
    let pem = trust["pem"].as_str().unwrap();
    let file = std::fs::read_to_string(server.dir.0.join("web/device-certificate.pem")).unwrap();
    let lines = |t: &str| t.lines().map(str::to_owned).collect::<Vec<_>>();
    assert!(file.contains("PRIVATE KEY") && !list.to_string().contains("PRIVATE"));
    assert!(
        lines(&file).ends_with(&lines(pem)) && pem.starts_with("-----BEGIN CERTIFICATE-----\n")
    );

    // Another user does not see or remove them.
    let mut other = user(&mut c, "other", &["watch"]).await;
    let theirs = other.call("GET", "/api/tokens", None).await.1;
    assert_eq!(theirs["tokens"], json!([]));
    // They may make tokens, so they need the certificate too, also without the permission for the settings.
    assert_eq!(theirs["trust"], *trust);
    let path = format!("/api/tokens/{}", a["id"].as_str().unwrap());
    let r = other.call("DELETE", &path, Some(json!({}))).await;
    assert_eq!(r.1["error"], "gone");
    let r = other
        .call("POST", "/api/mcp", Some(json!({ "on": false })))
        .await;
    assert_eq!(r.0, StatusCode::FORBIDDEN);

    let r = c.call("DELETE", &path, Some(json!({}))).await;
    assert_eq!(r.0, StatusCode::OK);
    assert_eq!(p.status().await, StatusCode::UNAUTHORIZED);
    assert_eq!(short.status().await, StatusCode::OK);

    // Two days later. The test cannot turn the clock, so it moves the end.
    let file = server.dir.0.join("web/auth.toml");
    let end = format!("expires = {}", b["expires"]);
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains(&end), "{text}");
    std::fs::write(&file, text.replace(&end, "expires = 1796100000")).unwrap();
    server.restart(&[]);
    (p.client.address, short.client.address) = (server.address, server.address);
    assert_eq!(short.status().await, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn both_kinds_of_clients_are_understood() {
    let (_server, _c, p) = begin().await;
    // Until 2025: it begins with `initialize`.
    for (asked, given) in [
        ("2025-11-25", "2025-11-25"),
        ("2025-06-18", "2025-06-18"),
        ("2024-11-05", "2025-11-25"),
    ] {
        let params = json!({ "protocolVersion": asked, "capabilities": {}, "clientInfo": { "name": "t", "version": "1" } });
        let (status, r) = p.ask(&[], "initialize", params).await;
        assert_eq!((status, &r["id"]), (StatusCode::OK, &json!(7)));
        assert_eq!(r["result"]["protocolVersion"], given);
        assert_eq!(r["result"]["serverInfo"]["name"], "gluur");
        assert!(r["result"]["instructions"].as_str().unwrap().len() > 100);
    }
    let old = [("mcp-protocol-version", "2025-11-25")];
    let note = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
    let r = p.raw("POST", &old, note).await;
    assert_eq!((r.status(), r.body().len()), (StatusCode::ACCEPTED, 0));
    assert_eq!(p.ask(&old, "ping", json!({})).await.1["result"], json!({}));
    let list = p.ask(&old, "tools/list", json!({})).await.1;
    let tools = list["result"]["tools"].as_array().unwrap().len();
    assert_eq!(tools, 15);
    assert!(list["result"]["resultType"].is_null());
    assert_eq!(
        p.ask(&old, "resources/list", json!({})).await.1["error"]["code"],
        -32601
    );

    // Since 2026: every request stands alone.
    let meta = json!({ "io.modelcontextprotocol/protocolVersion": MODERN, "io.modelcontextprotocol/clientCapabilities": {} });
    let head = |m| [("mcp-protocol-version", MODERN), ("mcp-method", m)];
    let only = json!({ "_meta": meta });
    let (status, r) = p
        .ask(&head("server/discover"), "server/discover", only.clone())
        .await;
    assert_eq!(status, StatusCode::OK, "{r}");
    assert_eq!(r["result"]["resultType"], "complete");
    assert_eq!(r["result"]["supportedVersions"][0], MODERN);
    let r = p
        .ask(&head("tools/list"), "tools/list", only.clone())
        .await
        .1;
    assert_eq!(r["result"]["tools"].as_array().unwrap().len(), tools);
    assert_eq!(r["result"]["cacheScope"], "private");
    let (status, r) = p
        .ask(&head("prompts/list"), "prompts/list", only.clone())
        .await;
    assert_eq!(
        (status, &r["error"]["code"]),
        (StatusCode::NOT_FOUND, &json!(-32601))
    );

    let call = json!({ "name": "status", "arguments": {}, "_meta": meta });
    let headers = [&head("tools/call")[..], &[("mcp-name", "status")]].concat();
    let r = p.ask(&headers, "tools/call", call.clone()).await.1;
    assert_eq!(
        (&r["result"]["resultType"], &r["result"]["isError"]),
        (&json!("complete"), &json!(false))
    );
    let (status, r) = p.ask(&head("tools/call"), "tools/call", call).await;
    assert_eq!(
        (status, &r["error"]["code"]),
        (StatusCode::BAD_REQUEST, &json!(-32020))
    );
    let future = json!({ "_meta": { "io.modelcontextprotocol/protocolVersion": "2031-01-01" } });
    let (status, r) = p
        .ask(
            &[("mcp-protocol-version", "2031-01-01")],
            "tools/list",
            future,
        )
        .await;
    assert_eq!(
        (status, &r["error"]["code"]),
        (StatusCode::BAD_REQUEST, &json!(-32022))
    );
    assert_eq!(r["error"]["data"]["requested"], "2031-01-01");

    for bad in [
        "",
        "{",
        "[]",
        "[{}]",
        "1",
        r#"{"id":1,"method":"ping"}"#,
        r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#,
    ] {
        assert_eq!(
            p.raw("POST", &[], bad).await.status(),
            StatusCode::BAD_REQUEST,
            "{bad}"
        );
    }
}

#[tokio::test]
async fn an_agent_sees_types_and_clicks() {
    let (server, _c, p) = begin().await;
    let before = p.sees(json!({})).await;
    assert_eq!((before.0, before.1), (1280, 720));
    p.does("type_text", json!({ "text": "Hi, 5%\n" })).await;
    let typed = [
        "keyboard 02 0b",
        "keyboard 00",
        "keyboard 00 0c",
        "keyboard 00",
        "keyboard 00 36",
        "keyboard 00",
        "keyboard 00 2c",
        "keyboard 00",
        "keyboard 00 22",
        "keyboard 00",
        "keyboard 02 22",
        "keyboard 00",
        "keyboard 00 28",
        "keyboard 00",
    ];
    eventually("the text arrives", || {
        (server.typed() == typed).then_some(())
    });
    // The letters are on the screen.
    let after = p.sees(json!({ "wait_ms": 300 })).await;
    let other = before
        .2
        .iter()
        .zip(&after.2)
        .filter(|(a, b)| a.abs_diff(**b) > 60);
    assert!(other.count() > 100, "nothing new on the screen");
    // A part is as large as asked, and has the same colours as there.
    let part = json!({ "region": { "x": 320, "y": 180, "width": 640, "height": 360 } });
    let (w, h, part) = p.sees(part).await;
    assert_eq!((w, h), (640, 360));
    let row = |p: &[u8], width: usize, x: usize, y: usize| p[3 * (y * width + x)..][..3].to_vec();
    let (a, b) = (row(&part, 640, 600, 10), row(&after.2, 1280, 920, 190));
    assert!(
        a.iter().zip(&b).all(|(a, b)| a.abs_diff(*b) < 12),
        "{a:?} {b:?}"
    );

    let from = server.typed().len();
    let new = |what: &str, want: &[&str]| {
        eventually(what, || (server.typed()[from..] == *want).then_some(()));
    };
    p.does("press_keys", json!({ "keys": ["ctrl+alt+delete", "win"] }))
        .await;
    let mut all = vec![
        "keyboard 05 4c",
        "keyboard 00",
        "keyboard 08",
        "keyboard 00",
    ];
    new("the keys", &all);
    p.does(
        "click",
        json!({ "x": 0, "y": 719, "button": "right", "count": 2, "hold": "ctrl" }),
    )
    .await;
    let (up, down) = ("mouse 00 12 32744 0", "mouse 02 12 32744 0");
    all.extend(["keyboard 01", up, down, up, down, up, "keyboard 00"]);
    new("the click", &all);
    p.does(
        "scroll",
        json!({ "x": 0, "y": 719, "direction": "down", "steps": 2 }),
    )
    .await;
    all.extend([up, "mouse 00 12 32744 -1", "mouse 00 12 32744 -1"]);
    new("the wheel", &all);
    p.does("drag", json!({ "x": 0, "y": 0, "to_x": 1279, "to_y": 719 }))
        .await;
    eventually("the end of the drag", || {
        let all = server.typed();
        let end = all.last()? == "mouse 00 32754 32744 0";
        (end && all[all.len() - 2] == "mouse 01 32754 32744 0").then_some(())
    });

    // Nothing is sent when a part of it is wrong.
    let count = server.typed().len();
    for (name, arguments) in [
        ("type_text", json!({ "text": "abc é" })),
        ("type_text", json!({ "text": "" })),
        ("type_text", json!({ "text": "a".repeat(2001) })),
        ("press_keys", json!({ "keys": ["a", "nothing"] })),
        ("press_keys", json!({ "keys": [] })),
        ("press_keys", json!({ "keys": ["a"], "hold_ms": 60000 })),
        ("click", json!({ "x": 1280, "y": 0 })),
        ("click", json!({ "x": 1, "y": 1, "count": 9 })),
        ("click", json!({ "x": 1, "y": 1, "hold": "a" })),
        ("click", json!({ "x": 1 })),
        ("move_mouse", json!({ "x": 1, "y": 1, "z": 1 })),
        (
            "screenshot",
            json!({ "region": { "x": 1200, "y": 0, "width": 100, "height": 10 } }),
        ),
    ] {
        p.fails(name, arguments).await;
    }
    a_moment().await;
    assert_eq!(server.typed().len(), count);
    // The log says what was done, but not what was typed.
    let log = server.output.text();
    assert!(
        log.contains("admin with the token Claude\" uses type_text"),
        "{log}"
    );
    assert!(!log.contains("Hi, 5"));
}

#[tokio::test]
async fn an_agent_hears_of_another_screen_size() {
    let (server, _c, p) = begin().await;
    p.sees(json!({})).await;
    server.size("1024x768 1024x768");
    // Nobody else watches, so the size is only looked for now.
    let (w, h, _) = p.sees(json!({})).await;
    assert_eq!((w, h), (1024, 768));
    p.does("click", json!({ "x": 512, "y": 384 })).await;
    let click = "mouse 01 16399 16404 0";
    eventually("the click", || {
        server.typed().iter().any(|l| l == click).then_some(())
    });
    server.size("1366x768 1366x768");
    let text = p.fails("screenshot", json!({})).await;
    assert!(
        text.contains("the screen size 1366x768 that this device cannot show"),
        "{text}"
    );
}

#[tokio::test]
async fn a_person_and_an_agent_take_turns() {
    let (server, c, p) = begin().await;
    let mut page = c.page().await;
    has_control(&mut page).await;
    assert_eq!(p.looks().await["control"], "somebody else");
    let said = p.fails("press_keys", json!({ "keys": ["a"] })).await;
    assert!(said.contains("Ask the person"), "{said}");
    p.fails("press_power", json!({ "button": "reset" })).await;
    p.fails("set_video_quality", json!({ "quality": "slow" }))
        .await;
    // Watching disturbs nobody.
    p.sees(json!({})).await;
    a_moment().await;
    assert_eq!((server.typed(), server.power().len()), (vec![], 2));

    p.does("take_control", json!({})).await;
    hears(&mut page, "the agent has control", |v| {
        v["mine"] == false && v["taken"] == true
    })
    .await;
    assert_eq!(p.looks().await["control"], "you");
    // The person takes it back while a key is down for long.
    let hold = p.call("press_keys", json!({ "keys": ["a", "b"], "hold_ms": 1500 }));
    let person = async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        ask(&mut page, json!({ "type": "control" })).await;
        has_control(&mut page).await;
    };
    let (r, ()) = tokio::join!(hold, person);
    assert_eq!(r["result"]["isError"], true, "{r}");
    assert_eq!(server.typed(), ["keyboard 00 04"]);
    assert!(server.record().ends_with("04\nrelease\n"));
    p.fails("press_keys", json!({ "keys": ["a"] })).await;

    // Nobody else: it needs no permission, and giving it back is possible.
    drop(page);
    a_moment().await;
    p.does("press_keys", json!({ "keys": ["c"] })).await;
    p.does("release_control", json!({})).await;
    a_moment().await;
    assert_eq!(p.looks().await["control"], "nobody");
}

#[tokio::test]
async fn what_an_agent_holds_ends_with_its_token_its_connection_and_the_switch() {
    let (server, mut c, p) = begin().await;
    let hold = json!({ "keys": ["a"], "hold_ms": 2000 });
    let down = |n: usize| {
        eventually("the key is down", || {
            (server
                .typed()
                .iter()
                .filter(|l| *l == "keyboard 00 04")
                .count()
                == n)
                .then_some(())
        });
    };
    let up = || {
        eventually("nothing is down", || {
            let last = server.record().lines().last()?.to_owned();
            ["release", "keyboard 00"]
                .contains(&last.as_str())
                .then_some(())
        });
    };
    // The connection breaks. The key still comes up.
    let quick = tokio::time::timeout(
        Duration::from_millis(500),
        p.call("press_keys", hold.clone()),
    );
    assert!(quick.await.is_err());
    down(1);
    up();

    let tokens = c.call("GET", "/api/tokens", None).await.1;
    let path = format!(
        "/api/tokens/{}",
        tokens["tokens"][0]["id"].as_str().unwrap()
    );
    let off = async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        turn(&mut c, false).await;
        let at = std::time::Instant::now();
        up();
        assert!(at.elapsed() < Duration::from_millis(700));
    };
    // This one waits for the first, and must not begin after that.
    let next = async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        p.call("press_keys", json!({ "keys": ["b"] })).await
    };
    let (r, next, ()) = tokio::join!(p.call("press_keys", hold.clone()), next, off);
    assert_eq!(r["result"]["isError"], true);
    assert_eq!(next["result"]["isError"], true);
    a_moment().await;
    assert!(!server.record().contains("keyboard 00 05"));
    down(2);

    turn(&mut c, true).await;
    let remove = async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        let r = c.call("DELETE", &path, Some(json!({}))).await;
        assert_eq!(r.0, StatusCode::OK);
        let at = std::time::Instant::now();
        up();
        assert!(at.elapsed() < Duration::from_millis(700));
    };
    let (r, ()) = tokio::join!(p.call("press_keys", hold), remove);
    assert_eq!(r["result"]["isError"], true);
    down(3);
}

#[tokio::test]
async fn an_agent_can_do_what_its_user_can_at_that_moment() {
    let (server, mut c, admin) = begin().await;
    // Nothing for users, tokens, network, certificate or updates, also not for an administrator.
    let names = |r: Value| -> Vec<String> {
        let tools = r["result"]["tools"].as_array().unwrap().iter();
        tools
            .map(|t| t["name"].as_str().unwrap().to_owned())
            .collect()
    };
    let all = names(admin.ask(&[], "tools/list", json!({})).await.1);
    for word in [
        "user",
        "token",
        "network",
        "certificate",
        "update",
        "permission",
        "password",
    ] {
        assert!(!all.iter().any(|n| n.contains(word)), "{all:?}");
    }
    assert!(
        !admin.looks().await["permissions"]
            .to_string()
            .contains("users")
    );

    let mut anna = user(&mut c, "anna", &["watch"]).await;
    let p = program(&mut anna, "bot").await;
    let few = ["status", "screenshot"];
    assert_eq!(names(p.ask(&[], "tools/list", json!({})).await.1), few);
    for name in all.iter().filter(|n| !few.contains(&n.as_str())) {
        let r = p
            .call(
                name,
                json!({ "keys": ["a"], "text": "a", "button": "reset", "x": 1, "y": 1 }),
            )
            .await;
        assert_eq!(r["error"]["code"], -32602, "{name}: {r}");
    }
    assert_eq!((server.typed(), server.power().len()), (vec![], 2));

    let id = anna.call("GET", "/api/state", None).await.1["user"]["id"].take();
    let path = format!("/api/users/{}", id.as_str().unwrap());
    let change = async |c: &mut Client, change: Value| {
        let body = json!({ "change": change, "password": PASSWORD });
        let r = c.call("POST", &path, Some(body)).await;
        assert_eq!(r.0, StatusCode::OK, "{}", r.1);
    };
    change(&mut c, json!({ "rights": ["watch", "input"] })).await;
    p.does("press_keys", json!({ "keys": ["a"] })).await;
    assert_eq!(p.looks().await["control"], "you");
    change(&mut c, json!({ "rights": ["images"] })).await;
    eventually("the control ends with the right", || {
        server.record().ends_with("release\n").then_some(())
    });
    assert_eq!(
        names(p.ask(&[], "tools/list", json!({})).await.1),
        ["status", "list_images"]
    );
    // Who may not watch hears nothing about the screen.
    assert!(p.looks().await["screen"].is_null());
    change(&mut c, json!({ "enabled": false })).await;
    assert_eq!(p.status().await, StatusCode::UNAUTHORIZED);
    change(&mut c, json!({ "enabled": true })).await;
    assert_eq!(p.status().await, StatusCode::OK);
    // A new password from an administrator is for when somebody else has got in.
    change(&mut c, json!({ "secret": "a new password for anna" })).await;
    assert_eq!(p.status().await, StatusCode::UNAUTHORIZED);
    let r = c
        .call("DELETE", &path, Some(json!({ "password": PASSWORD })))
        .await;
    assert_eq!(r.0, StatusCode::OK, "{}", r.1);
    assert_eq!(admin.status().await, StatusCode::OK);
}

/// The light says off, because nobody connected it. Whoever believes that presses the button, and the computer shuts down.
#[tokio::test]
async fn a_computer_that_runs_is_never_called_off() {
    let (server, c, p) = begin().await;
    let mut page = c.page().await;
    assert_eq!(p.looks().await["computer"], "on");
    std::fs::write(server.dir.0.join("sim/sim-dark"), "dark").unwrap();
    let end = std::time::Instant::now() + Duration::from_secs(10);
    while p.looks().await["computer"] == "on" {
        assert!(std::time::Instant::now() < end);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(p.looks().await["computer"], "unknown");
    // A page hears the same, and never the other word.
    hears(&mut page, "unknown", |v| {
        assert_ne!(v["power"]["computer"], "off");
        v["power"]["computer"] == "unknown"
    })
    .await;
}

#[tokio::test]
async fn an_agent_uses_power_drive_and_quality() {
    let (server, mut c, p) = begin().await;
    p.does("press_power", json!({ "button": "short" })).await;
    eventually("the press", || {
        (server.power()[2..] == ["power down", "power up"]).then_some(())
    });
    let end = std::time::Instant::now() + Duration::from_secs(10);
    while p.looks().await["computer"] != "off" {
        assert!(std::time::Instant::now() < end);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let said = p.fails("screenshot", json!({})).await;
    assert!(said.contains("computer is off"), "{said}");
    let said = p.fails("click", json!({ "x": 1, "y": 1 })).await;
    assert!(said.contains("no picture"), "{said}");

    let mut data = vec![b' '; 1_024_000];
    data[16 * 2048 + 1..][..5].copy_from_slice(b"CD001");
    let new = json!({ "name": "a.iso", "size": 1_024_000, "stamp": 7 });
    let r = c.call("POST", "/api/images", Some(new)).await;
    assert_eq!(r.0, StatusCode::OK, "{}", r.1);
    let r = c.part("/api/images/a.iso", 0, data).await;
    assert_eq!(r.0, StatusCode::OK, "{}", r.1);
    let list: Value = serde_json::from_str(&p.does("list_images", json!({})).await).unwrap();
    assert_eq!(list["images"][0]["name"], "a.iso");
    for bad in ["b.iso", "../auth.toml", "", "a.iso/../a.iso"] {
        p.fails("insert_image", json!({ "name": bad, "as": "cd" }))
            .await;
    }
    p.does("insert_image", json!({ "name": "a.iso", "as": "cd" }))
        .await;
    assert_eq!(
        p.looks().await["drive"],
        json!({ "image": "a.iso", "as": "cd" })
    );
    p.does("eject_image", json!({})).await;
    assert_eq!(p.looks().await["drive"], "empty");

    p.does("set_video_quality", json!({ "quality": "slow" }))
        .await;
    assert_eq!(p.looks().await["video_quality"], "slow");
    p.fails("set_video_quality", json!({ "quality": "best" }))
        .await;
}

async fn says_name(p: &Program, name: &str, title: Option<&str>) {
    let mut info = json!({ "name": name, "version": "1" });
    if let Some(t) = title {
        info["title"] = json!(t);
    }
    let params = json!({ "protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": info });
    assert_eq!(p.ask(&[], "initialize", params).await.0, StatusCode::OK);
}

#[tokio::test]
async fn everybody_sees_who_controls_as_far_as_they_may_know() {
    let (server, mut c, p) = begin().await;
    let mut page = c.page().await;
    has_control(&mut page).await;
    let anna = user(&mut c, "Anna", &["watch", "input"]).await;
    let mut hers = anna.page().await;
    // Names of users are for those who manage them.
    hears(&mut hers, "a person", |v| {
        v["who"] == json!({ "program": false, "own": false })
    })
    .await;
    let own = json!({ "program": false, "own": true, "name": "admin" });
    assert_eq!(p.looks().await["controlled_by"], own);
    let mut again = c.page().await;
    hears(&mut again, "the same user", |v| v["who"] == own).await;

    ask(&mut hers, json!({ "type": "control" })).await;
    hears(&mut again, "Anna", |v| {
        v["who"] == json!({ "program": false, "own": false, "name": "Anna" })
    })
    .await;
    // The token belongs to an administrator, but a program does not manage users.
    let seen = p.looks().await;
    assert_eq!(
        (&seen["control"], &seen["controlled_by"]),
        (
            &json!("somebody else"),
            &json!({ "program": false, "own": false })
        )
    );

    // Without a name of its own there is the one of the token.
    p.does("take_control", json!({})).await;
    let token = p_token(&mut c).await;
    let shows = |name: Option<&str>, token: Option<&str>| {
        let mut v = json!({ "program": true, "own": token.is_some() });
        if let Some(n) = name {
            v["name"] = json!(n);
        }
        if let Some(t) = token {
            v["token"] = json!(t);
        }
        v
    };
    hears(&mut again, "a program", |v| {
        v["who"] == shows(None, Some(&token))
    })
    .await;
    hears(&mut hers, "a program", |v| v["who"] == shows(None, None)).await;
    let seen = p.looks().await;
    assert_eq!(
        (&seen["control"], &seen["controlled_by"]),
        (&json!("you"), &Value::Null)
    );

    // It can call itself anything, and all of that is only text. It counts at the next thing that it does.
    let hostile = "\u{202e}admin\" \n controls\u{0} everything <img src=x onerror=alert(1)>";
    for (name, title, shown) in [
        ("claude-code", Some("Claude Code"), "Claude"),
        ("codex-mcp-client", Some("Codex"), "Codex"),
        ("some-tool", Some("Some tool"), "Some tool"),
        ("some-tool", None, "some-tool"),
        (hostile, None, "admin controls everything <img s"),
        ("x", Some("\u{202e}\u{200b}"), "x"),
    ] {
        says_name(&p, name, title).await;
        p.does("take_control", json!({})).await;
        hears(&mut again, shown, |v| {
            v["who"] == shows(Some(shown), Some(&token))
        })
        .await;
        hears(&mut hers, shown, |v| v["who"] == shows(Some(shown), None)).await;
    }
    // The other kind of client says it each time.
    let meta = json!({
        "io.modelcontextprotocol/protocolVersion": MODERN,
        "io.modelcontextprotocol/clientCapabilities": {},
        "io.modelcontextprotocol/clientInfo": { "name": "claude-ai", "version": "1" },
    });
    let head = [
        ("mcp-protocol-version", MODERN),
        ("mcp-method", "tools/call"),
        ("mcp-name", "take_control"),
    ];
    let params = json!({ "name": "take_control", "arguments": {}, "_meta": meta });
    let r = p.ask(&head, "tools/call", params).await;
    assert_eq!(r.0, StatusCode::OK, "{}", r.1);
    hears(&mut hers, "Claude", |v| v["who"]["name"] == "Claude").await;
    // A name gives no right.
    says_name(&p, "admin", Some("admin")).await;
    let r = Request::builder().uri("/api/users");
    let r = r.header("authorization", format!("Bearer {}", p.token));
    let r = p.client.send(r.body(Full::default()).unwrap()).await;
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

    p.does("release_control", json!({})).await;
    says_name(&p, "claude-code", None).await;
    p.does("take_control", json!({})).await;
    server
        .output
        .wait("web: \"admin with the token Claude\" at 127.0.0.1 controls the computer now, as \"Claude\"");
}

/// The name of the only token.
async fn p_token(c: &mut Client) -> String {
    let r = c.call("GET", "/api/tokens", None).await.1;
    r["tokens"][0]["name"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn a_person_gets_control_back_when_the_program_is_done() {
    let (server, mut c, p) = begin().await;
    let anna = user(&mut c, "Anna", &["watch", "input"]).await;
    let mut hers = anna.page().await;
    has_control(&mut hers).await;
    let mut other = c.page().await;
    hears(&mut other, "Anna", |v| v["who"]["name"] == "Anna").await;

    // She holds a key, and the program lets go of it.
    let down = vec![1, 0, 4, 0, 0, 0, 0, 0];
    use futures_util::SinkExt;
    let key = |d: &Vec<u8>| tokio_tungstenite::tungstenite::Message::binary(d.clone());
    hers.send(key(&down)).await.unwrap();
    eventually("the key is down", || {
        server.record().ends_with("keyboard 00 04\n").then_some(())
    });
    p.does("take_control", json!({})).await;
    hears(&mut hers, "the program", |v| v["who"]["program"] == true).await;
    p.does("release_control", json!({})).await;
    has_control(&mut hers).await;
    server
        .output
        .wait("web: \"Anna\" at 127.0.0.1 controls the computer again");
    a_moment().await;
    assert_eq!(server.typed(), ["keyboard 00 04"], "no key comes back");
    assert!(server.record().ends_with("release\n"));

    // Another person took it meanwhile, and that one keeps it.
    p.does("take_control", json!({})).await;
    ask(&mut other, json!({ "type": "control" })).await;
    has_control(&mut other).await;
    p.does("release_control", json!({})).await;
    a_moment().await;
    ask(&mut other, json!({ "type": "press", "press": "short" })).await;
    hears(&mut other, "the button is pressed", |v| {
        v["mine"] == true && v["power"]["pressing"] == "short"
    })
    .await;

    // The page is gone, so nobody has it.
    p.does("take_control", json!({})).await;
    drop(other);
    a_moment().await;
    p.does("release_control", json!({})).await;
    hears(&mut hers, "nobody", |v| {
        v["mine"] == false && v["taken"] == false && v["who"].is_null()
    })
    .await;

    // The same when its token ends.
    ask(&mut hers, json!({ "type": "control" })).await;
    has_control(&mut hers).await;
    p.does("take_control", json!({})).await;
    hears(&mut hers, "the program", |v| v["who"]["program"] == true).await;
    let r = c
        .call("POST", "/api/mcp", Some(json!({ "on": false })))
        .await;
    assert_eq!(r.0, StatusCode::OK, "{}", r.1);
    has_control(&mut hers).await;
}

/// Whoever knew the old password may have made a token.
#[tokio::test]
async fn a_new_password_removes_the_tokens_of_this_user_unless_they_shall_stay() {
    let server = Server::start();
    let mut c = server.owner().await;
    turn(&mut c, true).await;
    let mut anna = common::user(&mut c, "Anna", &["watch"]).await;
    let hers = program(&mut anna, "Hers").await;
    let mine = program(&mut c, "Mine").await;
    let (first, second) = ("the second password", "the third password");
    let change = |old: &str, new: &str, others: Option<bool>| {
        let mut body = json!({ "old": old, "new": new });
        if let Some(o) = others {
            body["others"] = o.into();
        }
        Some(body)
    };
    let body = change(PASSWORD, first, Some(false));
    let r = c.call("POST", "/api/password", body).await;
    assert_eq!(r.0, StatusCode::OK);
    assert_eq!(mine.status().await, StatusCode::OK);
    // Without a word about it they go.
    let body = change(first, second, None);
    let r = c.call("POST", "/api/password", body).await;
    assert_eq!(r.0, StatusCode::OK);
    assert_eq!(mine.status().await, StatusCode::UNAUTHORIZED);
    let list = c.call("GET", "/api/tokens", None).await.1;
    assert_eq!(list["tokens"], json!([]));
    assert_eq!(hers.status().await, StatusCode::OK);
}

#[tokio::test]
async fn a_program_types_with_caps_lock_off() {
    let (server, _c, p) = begin().await;
    p.does("press_keys", json!({ "keys": ["capslock"] })).await;
    let state = async |wanted: &str| {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            let s: Value = serde_json::from_str(&p.does("status", json!({})).await).unwrap();
            if s["caps_lock"] == wanted {
                return;
            }
            assert!(Instant::now() < end, "{s}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    state("on").await;
    let before = server.typed().len();
    p.does("type_text", json!({ "text": "a" })).await;
    state("on").await;
    let keys = ["39", "04", "39"].map(|k| [format!("keyboard 00 {k}"), "keyboard 00".into()]);
    assert_eq!(server.typed()[before..], keys.concat());
    server.lights("bad");
    let says = p.fails("type_text", json!({ "text": "a" })).await;
    assert!(says.contains("nothing was typed"), "{says}");
    server.lights("no ");
    state("the computer has not said it").await;
    let says = p.does("type_text", json!({ "text": "a" })).await;
    assert!(
        says.contains("does not say whether Caps Lock is on"),
        "{says}"
    );
}
