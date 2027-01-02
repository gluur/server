//! The page in a real browser. Needs a headless Chromium:
//! `GLUUR_BROWSER=/path/to/chromium cargo test -p gluur --test browser -- --ignored`
//! With `GLUUR_PICTURES=<folder>` the tests also store pictures of the screens.

#[path = "common/ca.rs"]
mod ca;
mod common;
#[path = "common/device.rs"]
mod device;
#[path = "common/hands.rs"]
mod hands;
#[path = "common/site.rs"]
mod site;
#[path = "common/updates.rs"]
mod updates;

use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use base64::Engine;
use common::{Dir, Output, PASSWORD, Server, a_moment, code_of, eventually, lines};
use device::Device;
use futures_util::{SinkExt, StreamExt};
use gluur_client::weak::{Link, Weak};
use gluur_core::random::Random;
use hands::{Act, CTRL, Script, TEXT, Z, check_everything, everything, got};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

/// A tab of a browser, driven with the DevTools protocol.
struct Tab {
    child: Child,
    _dir: Dir,
    output: Output,
    socket: WebSocketStream<TcpStream>,
    session: String,
    id: u64,
    /// Errors that the page or the browser reported.
    errors: Vec<String>,
    /// Requests to other sites that wait for an answer, when the test wants to see them.
    asked: Vec<Value>,
    /// How the keys were exchanged for what the page loaded, after `Network.enable`.
    groups: Vec<String>,
}

impl Drop for Tab {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if std::thread::panicking() {
            eprintln!("--- output of the browser ---\n{}", self.output.text());
        }
    }
}

impl Tab {
    async fn open(server: &Server, options: &[&str]) -> Tab {
        let mut t = Tab::empty(options).await;
        t.go(&server.address.to_string()).await;
        t
    }

    async fn go(&mut self, host: &str) {
        let p = json!({ "url": format!("https://{host}/") });
        self.call("Page.navigate", p).await;
    }

    async fn empty(options: &[&str]) -> Tab {
        let dir = Dir::new();
        let mut child = Command::new(
            std::env::var_os("GLUUR_BROWSER").expect("GLUUR_BROWSER names the browser"),
        )
        .args([
            "--headless",
            "--disable-gpu",
            "--no-first-run",
            "--remote-debugging-port=0",
        ])
        .args([
            "--ignore-certificate-errors",
            "--allow-loopback-in-peer-connection",
        ])
        .args(options)
        .arg(format!("--user-data-dir={}", dir.0.display()))
        .arg("about:blank")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
        let output = Output::default();
        output.follow(child.stderr.take().unwrap());
        let url = format!("ws://{}", output.wait("DevTools listening on ws://"));
        let host = url.split('/').nth(2).unwrap().to_owned();
        let tcp = TcpStream::connect(host).await.unwrap();
        let (socket, _) = tokio_tungstenite::client_async(url, tcp).await.unwrap();
        let mut t = Tab {
            child,
            _dir: dir,
            output,
            socket,
            session: String::new(),
            id: 0,
            errors: Vec::new(),
            asked: Vec::new(),
            groups: Vec::new(),
        };
        let target = t
            .call("Target.createTarget", json!({ "url": "about:blank" }))
            .await["targetId"]
            .clone();
        let s = t
            .call(
                "Target.attachToTarget",
                json!({ "targetId": target, "flatten": true }),
            )
            .await;
        t.session = s["sessionId"].as_str().unwrap().to_owned();
        for domain in ["Page.enable", "Runtime.enable", "Log.enable"] {
            t.call(domain, json!({})).await;
        }
        t.size(1280, 800, false).await;
        t
    }

    async fn call(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let params_text = params.to_string();
        let mut m = json!({ "id": self.id, "method": method, "params": params });
        if !self.session.is_empty() {
            m["sessionId"] = json!(self.session);
        }
        self.socket
            .send(Message::text(m.to_string()))
            .await
            .unwrap();
        loop {
            let m = tokio::time::timeout(Duration::from_secs(20), self.socket.next()).await;
            let m = m
                .unwrap_or_else(|_| panic!("the browser does not answer {method} {}", params_text));
            let Message::Text(m) = m.unwrap().unwrap() else {
                continue;
            };
            let m: Value = serde_json::from_str(&m).unwrap();
            if m["id"] == json!(self.id) {
                // The page was just being replaced by the next one, so there is no answer yet.
                let gone = m["error"]["message"] == "Inspected target navigated or closed";
                if gone && method == "Runtime.evaluate" {
                    return Value::Null;
                }
                assert!(m["error"].is_null(), "{method}: {}", m["error"]);
                return m["result"].clone();
            }
            if m["method"] == "Fetch.requestPaused" {
                self.asked.push(m["params"].clone());
            }
            let secure = &m["params"]["response"]["securityDetails"];
            if let Some(group) = secure["keyExchangeGroup"].as_str() {
                self.groups.push(group.to_owned());
            }
            let entry = &m["params"]["entry"];
            if m["method"] == "Runtime.exceptionThrown"
                || (m["method"] == "Log.entryAdded" && entry["level"] == "error")
            {
                self.errors.push(m["params"].to_string());
            }
        }
    }

    async fn js(&mut self, code: &str) -> Value {
        let p = json!({ "expression": code, "awaitPromise": true, "returnByValue": true, "userGesture": true });
        let r = self.call("Runtime.evaluate", p).await;
        assert!(
            r["exceptionDetails"].is_null(),
            "{code}: {}",
            r["exceptionDetails"]
        );
        r["result"]["value"].clone()
    }

    /// Waits until the code gives something true.
    async fn until(&mut self, code: &str) {
        let end = Instant::now() + Duration::from_secs(20);
        while self.js(code).await != json!(true) {
            if Instant::now() > end {
                let text = self.js("document.body.innerText").await;
                panic!(
                    "did not happen: {code}\npage: {text}\nerrors: {:?}",
                    self.errors
                );
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    async fn sees(&mut self, text: &str) {
        self.until(&format!(
            "document.body?.innerText.includes({}) === true",
            json!(text)
        ))
        .await;
    }

    async fn size(&mut self, width: u32, height: u32, phone: bool) {
        let p = json!({ "width": width, "height": height, "deviceScaleFactor": if phone { 2 } else { 1 }, "mobile": phone });
        self.call("Emulation.setDeviceMetricsOverride", p).await;
        self.call(
            "Emulation.setTouchEmulationEnabled",
            json!({ "enabled": phone }),
        )
        .await;
    }

    async fn dark(&mut self, dark: bool) {
        let v = if dark { "dark" } else { "light" };
        let p = json!({ "features": [{ "name": "prefers-color-scheme", "value": v }] });
        self.call("Emulation.setEmulatedMedia", p).await;
    }

    /// Clicks in the middle of an element, as a person does.
    async fn click(&mut self, selector: &str) {
        let s = json!(selector);
        self.until(&format!(
            "document.querySelector({s})?.checkVisibility() === true"
        ))
        .await;
        // Lists above it may still come in and push it away.
        let place = format!(
            "(() => {{ const e = document.querySelector({s}); if (!e) return null; e.scrollIntoView({{block: 'nearest'}}); const b = e.getBoundingClientRect(); const at = [b.x + b.width / 2, b.y + b.height / 2]; return e.contains(document.elementFromPoint(...at)) ? at : null; }})()"
        );
        let (mut at, end) = (Value::Null, Instant::now() + Duration::from_secs(10));
        loop {
            let now = self.js(&place).await;
            if now == at && !now.is_null() {
                break;
            }
            assert!(Instant::now() < end, "{selector} cannot be clicked: {now}");
            at = now;
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        self.mouse("mousePressed", &at, 1).await;
        self.mouse("mouseReleased", &at, 0).await;
    }

    async fn mouse(&mut self, kind: &str, at: &Value, buttons: u32) {
        let p = json!({ "type": kind, "x": at[0], "y": at[1], "button": "left", "buttons": buttons, "clickCount": 1 });
        self.call("Input.dispatchMouseEvent", p).await;
    }

    /// Opens this page of the settings, as a person does: `video`, `account`, `users`, `agents`, `network`, `device` or `updates`.
    async fn settings(&mut self, page: &str) {
        // The page may still be loading.
        self.until("document.querySelector('#settings') !== null")
            .await;
        // With the address of a settings page, they open by themselves.
        self.until(
            "document.querySelector('#settings')?.open || !location.hash.startsWith('#settings/')",
        )
        .await;
        if self.js("document.querySelector('#settings').open").await == false {
            self.click("#settings-open").await;
        }
        // On a small screen the menu is a page of its own.
        if self
            .js("document.querySelector('#settings-back').checkVisibility()")
            .await
            == true
        {
            self.click("#settings-back").await;
        }
        self.click(&format!("#menu a[href='#settings/{page}']"))
            .await;
        self.until(&format!(
            "document.querySelector('#page-{page}').checkVisibility()"
        ))
        .await;
    }

    /// Opens a folded part of the settings, as a person does.
    async fn unfold(&mut self, inside: &str) {
        let s = json!(inside);
        self.js(&format!(
            "document.querySelector({s}).closest('details').querySelector('summary').id = 'unfold'"
        ))
        .await;
        self.click("#unfold").await;
        self.js("document.querySelector('#unfold').id = ''").await;
        self.until(&format!("document.querySelector({s}).checkVisibility()"))
            .await;
    }

    /// "Paste text" is in the panel "Keys", and takes its place.
    async fn open_paste(&mut self) {
        self.click("#keys-open").await;
        self.click("#paste-open").await;
        self.until("document.querySelector('#paste').matches(':popover-open') && !document.querySelector('#keys').matches(':popover-open')").await;
    }

    async fn write(&mut self, selector: &str, text: &str) {
        self.click(selector).await;
        self.call("Input.insertText", json!({ "text": text })).await;
    }

    /// Chooses a file as in the dialog of the browser.
    async fn choose(&mut self, selector: &str, file: &std::path::Path) {
        self.choose_all(selector, &[file]).await;
    }

    async fn choose_all(&mut self, selector: &str, files: &[&std::path::Path]) {
        let code = format!("document.querySelector({})", json!(selector));
        let r = self
            .call("Runtime.evaluate", json!({ "expression": code }))
            .await;
        let p = json!({ "files": files, "objectId": r["result"]["objectId"] });
        self.call("DOM.setFileInputFiles", p).await;
    }

    async fn key(&mut self, kind: &str, code: &str, key: &str, modifiers: u32) {
        self.call(
            "Input.dispatchKeyEvent",
            // With its number, the browser also does what it does itself with this key.
            json!({ "type": kind, "code": code, "key": key, "modifiers": modifiers,
                "windowsVirtualKeyCode": match code { "Escape" => 27, "Enter" => 13, "Tab" => 9, _ => 0 },
                "text": if code == "Enter" { "\r" } else { "" } }),
        )
        .await;
    }

    async fn picture(&mut self, name: &str) {
        let Some(folder) = std::env::var_os("GLUUR_PICTURES") else {
            return;
        };
        let data = self
            .call("Page.captureScreenshot", json!({ "format": "png" }))
            .await["data"]
            .clone();
        let file = std::path::Path::new(&folder).join(format!("{name}.png.b64"));
        std::fs::write(file, data.as_str().unwrap()).unwrap();
    }

    /// The same screen on a phone. Nothing may stick out.
    async fn on_a_phone(&mut self, name: &str) {
        self.size(390, 844, true).await;
        self.js("document.querySelector('#pages').scrollTop = 0")
            .await;
        self.fits(390).await;
        self.picture(name).await;
        self.size(1280, 800, false).await;
    }

    async fn setup(&mut self) {
        self.setup_with(1280).await;
    }

    async fn setup_with(&mut self, width: u32) {
        self.sees("Set up this device").await;
        self.write("#setup-password", PASSWORD).await;
        self.write("#setup-again", PASSWORD).await;
        if self
            .js("document.querySelector('#setup-look')?.checkVisibility()")
            .await
            == true
        {
            self.click("#setup-look-no").await;
        }
        self.click("#setup button").await;
        // Small screens do not show this text.
        self.until(&format!(
            "document.querySelector('#status').textContent.startsWith('{width}')"
        ))
        .await;
    }

    /// Nothing sticks out at the side.
    async fn fits(&mut self, width: u32) {
        let r = self.js(&format!("[...document.querySelectorAll('button, input, p, h1, h2')].filter(e => e.checkVisibility() && (e.getBoundingClientRect().right > {width} + 1 || e.getBoundingClientRect().left < -1)).map(e => e.outerHTML)")).await;
        assert_eq!(r, json!([]));
        // Safari on an iPhone zooms into a field with letters below 16 pixels.
        let small = self.js("matchMedia('(pointer: coarse)').matches ? [...document.querySelectorAll('input:not([type=radio], [type=checkbox], [type=file]), select, textarea')].filter(e => parseFloat(getComputedStyle(e).fontSize) < 16).map(e => e.id) : []").await;
        assert_eq!(small, json!([]));
    }

    /// Only the answers that the test asked for may be reported as errors.
    fn no_errors(&self, expected: &[&str]) {
        let bad: Vec<_> = self
            .errors
            .iter()
            .filter(|e| !expected.iter().any(|x| e.contains(x)))
            .collect();
        assert!(bad.is_empty(), "{bad:#?}");
    }
}

fn recorded(server: &Server, line: &str) {
    eventually(
        &format!("the record has \"{line}\", it is:\n{}", server.record()),
        || {
            server
                .record()
                .lines()
                .any(|l| l.contains(line))
                .then_some(())
        },
    );
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn a_person_sets_up_watches_types_and_logs_in_again() {
    let server = Server::start();
    let mut t = Tab::open(&server, &[]).await;
    t.sees("Set up this device").await;
    t.dark(false).await;
    t.picture("setup-light").await;
    t.write("#setup-password", PASSWORD).await;
    t.write("#setup-again", "something else").await;
    t.click("#setup button").await;
    t.sees("The passwords are not the same.").await;
    t.js("document.querySelector('#setup-again').value = document.querySelector('#setup-password').value").await;
    t.click("#setup button").await;
    t.until("document.querySelector('#status').textContent.startsWith('1280')")
        .await;

    // WebRTC, and the picture goes on.
    assert!(
        !t.js("document.querySelector('#status').textContent")
            .await
            .as_str()
            .unwrap()
            .contains("without")
    );
    t.until("document.querySelector('video').videoWidth === 1280")
        .await;
    let n = "document.querySelector('video').getVideoPlaybackQuality().totalVideoFrames";
    let before = t.js(n).await.as_u64().unwrap();
    t.until(&format!("{n} > {}", before + 30)).await;

    // Keys and mouse.
    t.key("rawKeyDown", "ShiftLeft", "Shift", 8).await;
    t.key("rawKeyDown", "KeyG", "G", 8).await;
    t.key("keyUp", "KeyG", "G", 8).await;
    t.key("keyUp", "ShiftLeft", "Shift", 0).await;
    recorded(&server, "keyboard 02 0a");
    t.click("#stage").await;
    recorded(&server, "mouse 01 16384 16384 0");
    t.click("#keys-open").await;
    t.sees("Hold for the next key").await;
    t.picture("keys-light").await;
    t.click("#combos button").await;
    recorded(&server, "keyboard 05 4c");
    t.js("document.querySelector('#keys').hidePopover()").await;
    // The page gives the focus back a moment later.
    t.until("document.activeElement === document.querySelector('#stage')")
        .await;
    t.key("rawKeyDown", "Escape", "Escape", 0).await;
    recorded(&server, "keyboard 00 29");
    t.key("keyUp", "Escape", "Escape", 0).await;
    t.picture("live").await;

    // Settings.
    t.settings("account").await;
    t.sees("This browser").await;
    t.picture("settings-light").await;
    // The system around this server does not want it.
    t.until("document.querySelector('#ssh').hidden").await;
    t.unfold("#password").await;
    // Passkeys and tokens go too, unless somebody says no, and then the page says what that means.
    let stay = "document.querySelector('#password-stay').checkVisibility()";
    assert_eq!(
        t.js("document.querySelector('#password-others').checked")
            .await,
        true
    );
    assert_eq!(t.js(stay).await, false);
    t.picture("password-light").await;
    t.click("#password-others").await;
    t.sees("Your passkeys and the tokens of your programs stay.")
        .await;
    t.picture("password-stay-light").await;
    t.on_a_phone("password-stay-phone").await;
    t.click("#password-others").await;
    assert_eq!(t.js(stay).await, false);
    t.write("#password-old", "not my password").await;
    t.write("#password-new", "another password").await;
    t.write("#password-again", "another password").await;
    t.click("#password button").await;
    t.sees("The current password is not right.").await;
    t.js("document.querySelector('#password-old').value = ''")
        .await;
    t.write("#password-old", PASSWORD).await;
    t.click("#password button").await;
    t.until("!document.querySelector('#settings').open").await;
    t.sees("1280 \u{d7} 720").await;

    t.settings("updates").await;
    t.sees("Gluur server").await;
    t.click("#logout").await;
    t.until("document.querySelector('#login').checkVisibility()")
        .await;
    t.dark(true).await;
    t.picture("login-dark").await;
    t.write("#login-password", PASSWORD).await;
    t.click("#login button").await;
    t.sees("The name or the password is not right.").await;
    t.js("document.querySelector('#login-password').value = ''")
        .await;
    t.write("#login-password", "another password").await;
    t.click("#login button").await;
    t.sees("1280 \u{d7} 720").await;
    t.no_errors(&["403 (Forbidden)"]);
}

/// Who has the permission for the settings sees the certificate, and only an administrator changes it. And a page can lose its place.
#[tokio::test]
#[ignore = "needs a browser"]
async fn what_only_an_administrator_can_do() {
    let server = Server::start();
    let mut c = server.owner().await;
    let anna = common::user(&mut c, "Anna", &["watch", "settings"]).await;
    let ben = common::user(&mut c, "Ben", &["watch"]).await;
    let mut t = Tab::open(&server, &[]).await;
    t.write("#login-name", "Anna").await;
    t.write("#login-password", PASSWORD).await;
    t.click("#login button").await;
    t.sees("1280 \u{d7} 720").await;
    t.settings("device").await;
    t.sees("Made by this device").await;
    let sees = "['#certificate-new', '#certificate-remove'].map((s) => document.querySelector(s).checkVisibility())";
    assert_eq!(t.js(sees).await, json!([false, false]));
    t.sees("An administrator can choose another one.").await;
    t.dark(false).await;
    t.picture("certificate-anna").await;
    t.click("#settings-close").await;
    // Her page is the oldest of all.
    let mut pages = Vec::new();
    for (who, count) in [(&anna, 3), (&ben, 4)] {
        for _ in 0..count {
            pages.push(who.live(Some(&who.origin())).await.unwrap());
            common::hears(pages.last_mut().unwrap(), "a place", |_| true).await;
        }
    }
    let mut mine = c.live(Some(&c.origin())).await.unwrap();
    common::hears(&mut mine, "a place", |_| true).await;
    t.sees("Too many pages are open, or an administrator needed this place.")
        .await;
    t.picture("no-place").await;
    // It does not come back by itself, and works again when there is room.
    drop(pages);
    a_moment().await;
    t.click("#notice-button").await;
    t.sees("1280 \u{d7} 720").await;
}

/// Somebody guesses the password of Anna from many addresses, and she logs in for the first time.
#[tokio::test]
#[ignore = "needs a browser"]
async fn a_login_says_why_it_is_slow() {
    let server = Server::start();
    let mut c = server.owner().await;
    let anna =
        json!({ "name": "Anna", "rights": ["watch"], "secret": PASSWORD, "password": PASSWORD });
    let r = c.call("POST", "/api/users", Some(anna)).await;
    assert_eq!(r.0, 200, "{}", r.1);
    let body = json!({ "name": "Anna", "password": "wrong password" }).to_string();
    let (origin, len) = (c.origin(), body.len());
    let host = origin.trim_start_matches("https://");
    for n in 1..=10 {
        let mut s = c.connect_from([127, 0, 1, n].into()).await.unwrap();
        let ask = format!(
            "POST /api/login HTTP/1.1\r\nHost: {host}\r\nOrigin: {origin}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {len}\r\n\r\n{body}"
        );
        s.write_all(ask.as_bytes()).await.unwrap();
        let _ = s.read_to_end(&mut Vec::new()).await;
    }
    let mut t = Tab::open(&server, &[]).await;
    t.dark(false).await;
    t.write("#login-name", "Anna").await;
    t.write("#login-password", PASSWORD).await;
    t.click("#login button").await;
    t.sees("Somebody tried many wrong passwords.").await;
    t.picture("login-slow").await;
    t.on_a_phone("login-slow-phone").await;
    tokio::time::sleep(std::time::Duration::from_secs(31)).await;
    t.click("#login button").await;
    t.sees("1280 \u{d7} 720").await;
}

/// The list of logins: a mark for this browser, and a phone that is logged out from here.
#[tokio::test]
#[ignore = "needs Chromium"]
async fn a_person_sees_the_own_logins_and_ends_one() {
    const ROWS: &str = "[...document.querySelectorAll('#sessions li')]";
    let server = Server::start();
    let mut t = Tab::open(&server, &[]).await;
    t.dark(false).await;
    t.setup().await;
    let mut phone = Tab::open(&server, &[]).await;
    phone
        .call(
            "Emulation.setUserAgentOverride",
            json!({ "userAgent": "Mozilla/5.0 (iPhone; CPU iPhone OS 26_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Mobile/15E148 Safari/604.1" }),
        )
        .await;
    phone.write("#login-password", PASSWORD).await;
    phone.click("#login button").await;
    phone.sees("1280 \u{d7} 720").await;

    t.settings("account").await;
    t.until(&format!("{ROWS}.length === 2")).await;
    let kinds = format!(
        "{ROWS}.map((e) => [e.querySelector('.kind').innerText.trim(), e.querySelector('.mark').checkVisibility(), e.querySelector('button').checkVisibility()]).sort()"
    );
    assert_eq!(
        t.js(&kinds).await,
        json!([["Computer", true, false], ["Mobile", false, true]])
    );
    t.sees("Safari on iPhone").await;
    t.js("document.querySelector('#sessions').scrollIntoView({ block: 'center' })")
        .await;
    t.picture("logins-light").await;
    t.dark(true).await;
    t.picture("logins-dark").await;
    t.dark(false).await;
    t.size(360, 740, true).await;
    t.js("document.querySelector('#sessions').scrollIntoView({ block: 'center' })")
        .await;
    t.fits(360).await;
    t.picture("phone-logins").await;
    t.size(1280, 800, false).await;

    t.click("[aria-label^='Log out Safari on iPhone']").await;
    t.until(&format!("{ROWS}.length === 1")).await;
    phone
        .until("document.querySelector('#login').checkVisibility()")
        .await;
    t.no_errors(&[]);
}

/// Much longer than each limit for silence: 35 s for the live connection, and those of WebRTC. The page would connect again by itself, so what the
/// server says counts too.
#[tokio::test]
#[ignore = "needs Chromium"]
async fn viewers_stay_for_minutes() {
    const TIME: Duration = Duration::from_secs(150);
    let server = Server::start();
    let mut t = Tab::open(&server, &[]).await;
    t.setup().await;
    t.until("document.querySelector('video').videoWidth === 1280")
        .await;
    let n = "document.querySelector('video').getVideoPlaybackQuality().totalVideoFrames";
    let before = t.js(n).await.as_u64().unwrap();
    let mut c = server.client();
    assert!(c.login(PASSWORD).await.0.is_success());
    let (mut over_rtc, mut without) = (c.page().await, c.page().await);
    let (over_rtc, without) = tokio::join!(
        gluur_client::watch(&mut over_rtc, usize::MAX, TIME),
        gluur_client::direct(&mut without, usize::MAX, TIME),
    );
    let seen = t.js(n).await.as_u64().unwrap() - before;
    println!(
        "{seen} pictures in the browser, {} over WebRTC, {} without",
        over_rtc.at.len(),
        without.at.len()
    );
    for p in [&over_rtc, &without] {
        assert_eq!((p.problem(), p.breaks), (None, 0));
        assert!(p.at.len() as u64 > TIME.as_secs() * 25, "{}", p.at.len());
    }
    assert!(seen > TIME.as_secs() * 25, "{seen}");
    let ended = server.output.text().matches("a viewer ended").count();
    assert!(ended <= 1, "{ended} ended, and only our own one may have");
    t.no_errors(&[]);
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn without_webrtc_the_picture_still_comes() {
    let server = Server::start();
    let mut t = Tab::open(
        &server,
        &["--force-webrtc-ip-handling-policy=disable_non_proxied_udp"],
    )
    .await;
    // The picture does not wait until WebRTC has failed.
    let begin = Instant::now();
    t.setup().await;
    t.until("document.querySelector('canvas').width === 1280")
        .await;
    assert!(
        begin.elapsed() < Duration::from_secs(5),
        "{:?}",
        begin.elapsed()
    );
    assert!(!server.output.text().contains("without WebRTC"));
    let n = "(async () => { const c = document.querySelector('canvas'), g = c.getContext('2d'); let n = 0, last = ''; for (let i = 0; i < 40; i++) { const now = g.getImageData(0, 0, 1280, 720).data.reduce((a, b, i) => (a + b * (i % 977)) | 0, 0); if (now !== last) n++; last = now; await new Promise((go) => setTimeout(go, 150)); } return n; })()";
    // It goes on while the page gives up WebRTC, which is after 6 s.
    let changes = t.js(n).await.as_u64().unwrap();
    assert!(changes > 20, "{changes}");
    t.sees("without WebRTC: no connection over UDP").await;
    eventually("it is in the log", || {
        (server.output.text().contains("without WebRTC: no packet")).then_some(())
    });
    let log = server.output.text();
    let line = log
        .lines()
        .find(|l| l.contains("gets the picture without WebRTC"));
    let line = line.unwrap();
    assert!(
        line.contains(&format!(
            "no packet over UDP came from the browser to {}",
            server.address
        )),
        "{line}"
    );
    t.until(ABOUT_30).await;
    t.click("#stage").await;
    t.picture("live-direct").await;
    t.no_errors(&[]);
}

/// As on a device: a private address, and the page on port 443. Browsers ignore this port for WebRTC there, and say nothing. The other tests use
/// high ports, so none of them saw that. `tools/test-browser.sh` makes a network for this one.
#[tokio::test]
#[ignore = "needs Chromium"]
async fn a_page_on_port_443_gets_webrtc_on_another_port() {
    let server = Server::with(&["--listen", "10.9.9.9:443"]);
    let mut t = Tab::open(&server, &[]).await;
    t.setup().await;
    t.until("!document.querySelector('video').hidden && document.querySelector('video').videoWidth === 1280")
        .await;
    // Longer than the page waits before it gives up.
    tokio::time::sleep(Duration::from_secs(7)).await;
    let text = t.js("document.querySelector('#status').textContent").await;
    assert!(!text.as_str().unwrap().contains("without"), "{text}");
    assert!(server.output.text().contains("over UDP port 8443"));
    assert!(!server.output.text().contains("without WebRTC"));
    t.no_errors(&[]);

    // Who types the address without anything gets there too.
    t.call(
        "Page.navigate",
        json!({ "url": "http://10.9.9.9/#settings/video" }),
    )
    .await;
    t.until("location.protocol === 'https:' && location.port === ''")
        .await;
    t.sees("1280 \u{d7} 720").await;

    // This browser does ignore port 443 there, so the test above can see the fault. It sends to another one.
    for (port, comes) in [(443, false), (3478, true)] {
        let socket = std::net::UdpSocket::bind(("10.9.9.9", port)).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        let other = format!(
            "const now = RTCPeerConnection.prototype.setRemoteDescription; RTCPeerConnection.prototype.setRemoteDescription = function (d) {{ return now.call(this, {{ type: d.type, sdp: d.sdp.replace(/ 8443 typ/g, ' {port} typ') }}); }};"
        );
        let added = t
            .call(
                "Page.addScriptToEvaluateOnNewDocument",
                json!({ "source": other }),
            )
            .await;
        t.call("Page.reload", json!({})).await;
        t.sees("without WebRTC: no connection over UDP port 8443")
            .await;
        assert_eq!(socket.recv(&mut [0; 2000]).is_ok(), comes, "{port}");
        t.call("Page.removeScriptToEvaluateOnNewDocument", added)
            .await;
    }
    let says = "gets the picture without WebRTC: no packet over UDP came from the browser to 10.9.9.9:8443";
    eventually("both are in the log", || {
        (server.output.text().matches(says).count() == 2).then_some(())
    });
}

/// The page says how many pictures arrive. The simulated computer sends 60 to the device, and the device 30 to the page.
const ABOUT_30: &str = "(() => { const n = document.querySelector('#status').textContent.match(/, ([0-9]+) pictures per second/); return Boolean(n) && n[1] > 10 && n[1] < 45; })()";

#[tokio::test]
#[ignore = "needs Chromium"]
async fn when_webrtc_needs_long_the_picture_comes_the_other_way_until_then() {
    let server = Server::start();
    let mut t = Tab::empty(&[]).await;
    let slow = "const now = RTCPeerConnection.prototype.setRemoteDescription; RTCPeerConnection.prototype.setRemoteDescription = async function (d) { await new Promise((go) => setTimeout(go, 3500)); return now.call(this, d); };";
    t.call(
        "Page.addScriptToEvaluateOnNewDocument",
        json!({ "source": slow }),
    )
    .await;
    t.go(&server.address.to_string()).await;
    t.setup().await;
    t.until("!document.querySelector('canvas').hidden && document.querySelector('canvas').width === 1280")
        .await;
    t.until("document.querySelector('canvas').hidden && document.querySelector('video').videoWidth === 1280")
        .await;
    t.until(ABOUT_30).await;
    let text = t.js("document.querySelector('#status').textContent").await;
    assert!(!text.as_str().unwrap().contains("without"), "{text}");
    // The time to give up is over.
    tokio::time::sleep(Duration::from_secs(4)).await;
    t.until("!document.querySelector('video').hidden").await;
    assert!(!server.output.text().contains("without WebRTC"));
    t.no_errors(&[]);
}

/// The device lets go of a key that is not proved to be held, see `Grip` in gluur-core.
#[tokio::test]
#[ignore = "needs Chromium"]
async fn the_page_says_how_long_a_key_has_been_down() {
    let server = Server::start();
    let mut t = Tab::open(&server, &[]).await;
    t.setup().await;
    // Two keys at different times, then the page is held up, as by a large picture.
    let code = "import('/source/input.js').then(async ({ InputSender }) => {
        const all = []; const start = performance.now();
        const s = new InputSender(document.createElement('div'), (d) => all.push([performance.now() - start, ...d]), () => ({ width: 1, height: 1 }), () => {});
        const e = (type, code) => s.key(new KeyboardEvent(type, { code }), type === 'keydown');
        const wait = (ms) => new Promise((go) => setTimeout(go, ms));
        e('keydown', 'KeyA'); await wait(70); e('keydown', 'KeyB'); await wait(400);
        const before = all.length;
        e('keyup', 'KeyA'); e('keyup', 'KeyB'); e('keydown', 'KeyC');
        while (performance.now() - start < 1000);
        await wait(1); s.report(); e('keyup', 'KeyC');
        await wait(150);
        const keys = all.length;
        s.buttons = 1; await wait(1300); s.buttons = 0;
        return [before, all.splice(0, keys), all.length];
    })";
    let r = t.js(code).await;
    let before = r[0].as_u64().unwrap() as usize;
    let all: Vec<Vec<f64>> = serde_json::from_value(r[1].clone()).unwrap();
    for w in all[..before].windows(2) {
        assert!(w[1][0] - w[0][0] < 90.0, "too long without a word: {all:?}");
    }
    let mut starts = [None; 2];
    for m in &all[..before] {
        assert_eq!((m.len(), m[1]), (15, 7.0));
        for (i, start) in starts.iter_mut().enumerate() {
            if m[3 + i] != 0.0 {
                let real = m[0] - *start.get_or_insert(m[0]);
                let says = m[9 + i] * 4.0;
                assert!(says == 1020.0 || (real - says).abs() < 10.0, "{all:?}");
            }
        }
    }
    for start in starts.map(Option::unwrap) {
        // The device waits for this one until 230 ms.
        let proof = |m: &&Vec<f64>| (180.0..220.0).contains(&(m[0] - start));
        assert!(all[..before].iter().any(|m| proof(&m)), "{all:?}");
    }
    // Maybe it went up meanwhile, and the browser did not say it yet.
    let c = all.iter().rfind(|m| m[3] == 6.0).unwrap();
    assert!(c[9] * 4.0 <= 200.0, "{all:?}");
    assert_eq!(all.last().unwrap()[3], 0.0, "it goes on without a key");
    // After 3 s without it the device lets go of a button, and the network can be silent for 2 s.
    assert!(r[2].as_u64() >= Some(2), "{r}");

    // On the computer a held key is down all the time.
    t.click("#stage").await;
    let from = server.typed().len();
    t.key("rawKeyDown", "KeyA", "a", 0).await;
    tokio::time::sleep(Duration::from_millis(1200)).await;
    t.key("keyUp", "KeyA", "a", 0).await;
    a_moment().await;
    let mut keys = server.typed().split_off(from);
    assert!(keys.len() > 15, "{keys:?}");
    keys.retain(|l| l.starts_with("keyboard"));
    keys.dedup();
    assert_eq!(keys, ["keyboard 00 04", "keyboard 00"]);
    t.no_errors(&[]);
}

/// Does all this with the keyboard and the mouse of the browser.
async fn play(t: &mut Tab, script: &Script, buttons: &mut u32) {
    let stage = "(() => { const b = document.querySelector('#stage').getBoundingClientRect(); return [b.x, b.y, b.width, b.height]; })()";
    let stage: [f64; 4] = serde_json::from_value(t.js(stage).await).unwrap();
    let (mut at, mut modifiers) = (json!([0, 0]), 0);
    let start = Instant::now();
    for (time, act) in script.sorted() {
        let time = start + Duration::from_millis(time);
        tokio::time::sleep_until(time.into()).await;
        match act {
            Act::Key(key, down) => {
                let kind = if down { "rawKeyDown" } else { "keyUp" };
                let (code, name) = match key {
                    0x2c => ("Space".into(), " ".into()),
                    k => {
                        let c = char::from(b'A' + k - 4);
                        (format!("Key{c}"), c.to_ascii_lowercase().to_string())
                    }
                };
                t.key(kind, &code, &name, modifiers).await;
            }
            Act::Modifier(bit, down) => {
                let kind = if down { "rawKeyDown" } else { "keyUp" };
                let (code, name, is) = if bit == CTRL {
                    ("ControlLeft", "Control", 2)
                } else {
                    ("ShiftLeft", "Shift", 8)
                };
                modifiers = modifiers & !is | if down { is } else { 0 };
                t.key(kind, code, name, modifiers).await;
            }
            Act::Move(x, y) => {
                at = json!([
                    stage[0] + stage[2] * f64::from(x) / 1280.0,
                    stage[1] + stage[3] * f64::from(y) / 720.0
                ]);
                t.mouse("mouseMoved", &at, *buttons).await;
            }
            Act::Button(down) => {
                *buttons = down.into();
                let kind = if down {
                    "mousePressed"
                } else {
                    "mouseReleased"
                };
                t.mouse(kind, &at, *buttons).await;
            }
        }
    }
}

const NO_WEBRTC: &str = "delete window.RTCPeerConnection;";

/// The page over this network, with control.
async fn over(link: Link, webrtc: bool) -> (Server, Weak, Tab) {
    let server = Server::start();
    let any = "127.0.0.1:0".parse().unwrap();
    let weak = Weak::new(any, server.address, link).unwrap();
    let mut t = Tab::empty(&[]).await;
    if !webrtc {
        t.call(
            "Page.addScriptToEvaluateOnNewDocument",
            json!({ "source": NO_WEBRTC }),
        )
        .await;
    }
    t.go(&weak.address.to_string()).await;
    t.setup().await;
    t.click("#stage").await;
    // That was a click for the computer too.
    eventually("the click arrives", || {
        (got(&server.record()).clicks.len() == 2).then_some(())
    });
    (server, weak, t)
}

/// See `weak.rs` for the same without a browser.
#[tokio::test]
#[ignore = "needs Chromium"]
async fn a_weak_network_loses_and_repeats_nothing() {
    let slow = Link {
        rate: 3e6 / 8.0,
        ..Link::jumpy(3)
    };
    for (who, link, webrtc) in [
        ("jumpy", Link::jumpy(1), true),
        ("pausing", Link::pausing(2), true),
        // The pictures come over the same connection.
        ("3 Mbit/s", slow, false),
    ] {
        let (server, _weak, mut t) = over(link, webrtc).await;
        if !webrtc {
            server.screen("busy");
        }
        play(&mut t, &everything(link.seed), &mut 0).await;
        check_everything(&server, who);
        t.no_errors(&[]);
    }
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn a_connection_that_breaks_leaves_nothing_down() {
    let (server, weak, mut t) = over(Link::jumpy(1), true).await;
    let mut s = Script::default();
    s.add(0, Act::Move(300, 300));
    s.add(100, Act::Modifier(CTRL, true));
    s.add(150, Act::Key(Z, true));
    s.add(170, Act::Button(true));
    let mut buttons = 0;
    play(&mut t, &s, &mut buttons).await;
    eventually("all is down", || {
        let g = got(&server.record());
        (g.clicks.len() == 3 && g.text == "^z").then_some(())
    });
    weak.breaks();
    eventually("everything is up", || {
        got(&server.record()).down.is_empty().then_some(())
    });
    t.sees("Connection lost").await;
    weak.works();
    t.until("!document.querySelector('#watching').checkVisibility() && document.querySelector('#status').textContent.startsWith('1280')")
        .await;
    a_moment().await;
    // The person still holds the button and moves. What was dragged is dropped, and nothing else must be dragged from here.
    let mut s = Script::default();
    s.add(0, Act::Move(500, 400));
    s.add(100, Act::Move(600, 500));
    s.add(800, Act::Button(false));
    s.add(850, Act::Key(Z, false));
    s.add(900, Act::Modifier(CTRL, false));
    play(&mut t, &s, &mut buttons).await;
    a_moment().await;
    let g = got(&server.record());
    let text = g.text;
    assert_eq!((g.clicks.len(), g.down.len()), (4, 0), "{:?}", g.clicks);
    let mut s = Script::default();
    s.text(TEXT, &mut Random::new(1));
    s.add(19_900, Act::Move(600, 500));
    s.add(20_000, Act::Button(true));
    s.add(20_100, Act::Button(false));
    play(&mut t, &s, &mut buttons).await;
    a_moment().await;
    let g = got(&server.record());
    assert_eq!(g.text, format!("{text}{TEXT}"));
    assert_eq!((g.clicks.len(), g.down.len()), (6, 0), "{:?}", g.clicks);
}

/// macOS does not tell the browser that the keys of its own shortcuts went up.
#[tokio::test]
#[ignore = "needs Chromium"]
async fn a_modifier_that_nobody_holds_is_released() {
    let server = Server::start();
    let mut t = Tab::open(&server, &[]).await;
    t.setup().await;
    t.click("#stage").await;
    let ends = |text: &str| {
        let text = format!("{text}\n");
        let what = format!("{text:?} at the end of {}", server.record());
        eventually(&what, || server.record().ends_with(&text).then_some(()));
    };
    for (code, key, bit) in [
        ("ControlLeft", "Control", 2),
        ("ShiftLeft", "Shift", 10),
        ("MetaLeft", "Meta", 14),
    ] {
        t.key("rawKeyDown", code, key, bit).await;
    }
    recorded(&server, "keyboard 0b");
    // The next key comes alone.
    t.key("rawKeyDown", "KeyA", "a", 0).await;
    ends("keyboard 00 04");
    t.key("keyUp", "KeyA", "a", 0).await;
    ends("keyboard 00");
    // Or the mouse moves.
    t.key("rawKeyDown", "ShiftRight", "Shift", 8).await;
    ends("keyboard 20");
    let at = json!([400, 300]);
    t.mouse("mouseMoved", &at, 0).await;
    eventually("shift is released", || {
        let all = server.record();
        let last = all.lines().rfind(|l| l.starts_with("keyboard"));
        (last?.trim() == "keyboard 00").then_some(())
    });
    // What is held stays: a click with Shift, and AltGr, which is no Alt on Linux.
    t.key("rawKeyDown", "ShiftLeft", "Shift", 8).await;
    t.key("rawKeyDown", "KeyB", "B", 8).await;
    ends("keyboard 02 05");
    t.key("keyUp", "KeyB", "B", 8).await;
    ends("keyboard 02");
    t.key("keyUp", "ShiftLeft", "Shift", 0).await;
    let altgr = "import('/source/input.js').then(({ InputSender }) => { const all = []; const s = new InputSender(document.createElement('div'), (d) => all.push([...d].slice(0, 3).join(' ')), () => ({ width: 1, height: 1 }), () => {}); const e = (type, code, more) => s.key(new KeyboardEvent(type, { code, ...more }), type === 'keydown'); e('keydown', 'AltRight', { modifierAltGraph: true }); e('keydown', 'KeyQ', { modifierAltGraph: true }); e('keyup', 'KeyQ', { modifierAltGraph: true }); e('keyup', 'AltRight', {}); return all; })";
    assert_eq!(
        t.js(altgr).await,
        json!(["7 64 0", "7 64 20", "7 64 0", "7 0 0"])
    );
    // Closing a window with the keyboard or by its button gives the keys back to the computer.
    for close in ["Escape", "button"] {
        t.click("#drive-open").await;
        t.until("document.querySelector('#drive').matches(':popover-open')")
            .await;
        if close == "Escape" {
            t.key("rawKeyDown", "Escape", "Escape", 0).await;
            t.key("keyUp", "Escape", "Escape", 0).await;
        } else {
            t.click("#drive-open").await;
        }
        t.until("!document.querySelector('#drive').matches(':popover-open') && document.activeElement === document.querySelector('#stage')")
            .await;
    }
    t.no_errors(&[]);
}

/// The board for a Raspberry Pi with its test picture, so our own encoder in 1920x1080, with several parts in each picture.
#[tokio::test]
#[ignore = "needs Chromium"]
async fn a_browser_shows_the_pictures_of_the_software_encoder() {
    const OPTIONS: [&str; 6] = [
        "--board",
        "raspberry-pi",
        "--video-input",
        "pattern",
        "--software-encoder",
        "on",
    ];
    for (name, element, args) in [
        ("software-webrtc", "video", &[][..]),
        (
            "software-direct",
            "canvas",
            &["--force-webrtc-ip-handling-policy=disable_non_proxied_udp"][..],
        ),
    ] {
        let server = Server::with(&OPTIONS);
        let mut t = Tab::open(&server, args).await;
        t.setup_with(1920).await;
        let size = if element == "video" {
            "videoWidth"
        } else {
            "width"
        };
        t.until(&format!(
            "document.querySelector('{element}').{size} === 1920"
        ))
        .await;
        tokio::time::sleep(Duration::from_secs(2)).await;
        // Red, blue and black of the bars, in the first two parts, and the grey of the small letters in the last one. The white box may be
        // over one of them, so several places count.
        let look = format!(
            "(() => {{ const c = new OffscreenCanvas(1920, 1080), g = c.getContext('2d');
            g.drawImage(document.querySelector('{element}'), 0, 0);
            const at = (x, y) => [...g.getImageData(x, y, 1, 1).data].slice(0, 3);
            const mean = (y) => {{ const d = g.getImageData(0, y, 1920, 20).data; let s = 0;
                for (let i = 0; i < d.length; i += 4) s += d[i]; return s * 4 / d.length; }};
            return [at(1320, 100), at(1320, 600), at(1560, 100), at(1560, 600), at(1800, 100), at(1800, 600), mean(800), mean(1050)]; }})()"
        );
        let mut good = [false; 5];
        for _ in 0..12 {
            let v = t.js(&look).await;
            let near = |i: usize, want: [i64; 3]| {
                (0..3).all(|c| v[i][c].as_i64().unwrap().abs_diff(want[c]) < 40)
            };
            good[0] |= near(0, [191, 0, 0]) && near(1, [191, 0, 0]);
            good[1] |= near(2, [0, 0, 191]) && near(3, [0, 0, 191]);
            good[2] |= near(4, [0, 0, 0]) && near(5, [0, 0, 0]);
            for i in [6, 7] {
                let grey = v[i].as_f64().unwrap();
                good[i - 3] |= (120.0..230.0).contains(&grey);
            }
            if good == [true; 5] {
                break;
            }
            println!("{name}: {v}");
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        t.picture(name).await;
        assert_eq!(good, [true; 5], "{name}");
        if element == "video" {
            let q = "(() => { const q = document.querySelector('video').getVideoPlaybackQuality(); return [q.totalVideoFrames, q.droppedVideoFrames]; })()";
            let before = t.js(q).await;
            tokio::time::sleep(Duration::from_secs(5)).await;
            let after = t.js(q).await;
            println!("5 s in the browser: {before} {after}");
            assert!(after[0].as_u64() > before[0].as_u64().map(|n| n + 50));
        }
        t.no_errors(&[]);
    }
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn a_person_manages_users() {
    let server = Server::start();
    let mut t = Tab::open(&server, &[]).await;
    t.setup().await;
    t.settings("account").await;
    t.sees("You are admin.").await;
    t.settings("users").await;
    t.sees("Administrator").await;
    t.until("document.querySelector('#users-list .you').checkVisibility()")
        .await;
    t.click("#user-add").await;
    t.write("#user-name", "Anna").await;
    t.click("#set-operator").await;
    t.write("#user-secret", "password of Anna").await;
    t.write("#user-password", "not my password").await;
    t.dark(false).await;
    t.picture("user-add").await;
    t.click("#user button.main").await;
    t.sees("Your Gluur password is not right.").await;
    t.js("document.querySelector('#user-password').value = ''")
        .await;
    t.write("#user-password", PASSWORD).await;
    t.click("#user button.main").await;
    t.until("document.querySelector('[aria-label=\"Change Anna\"]') !== null")
        .await;
    assert_eq!(
        t.js("document.querySelector('#user-part').hidden").await,
        true
    );
    t.picture("users").await;

    // Anna in another browser. She takes control, and sees only what she may do.
    let mut anna = Tab::open(&server, &[]).await;
    anna.sees("Log in").await;
    anna.write("#login-name", "anna").await;
    anna.write("#login-password", "password of Anna").await;
    anna.click("#login button").await;
    anna.sees("1280 \u{d7} 720").await;
    anna.click("#take-control").await;
    anna.until("!document.querySelector('#keys-open').disabled")
        .await;
    anna.settings("account").await;
    anna.sees("You are Anna.").await;
    let shown = "[...document.querySelectorAll('#menu a, #pages h2, #pages h3')].filter(e => e.checkVisibility()).map(e => e.textContent)";
    assert_eq!(
        anna.js(shown).await,
        json!([
            "Your account",
            "Your account",
            "Password",
            "Passkeys",
            "Two-factor authentication",
            "Your logins"
        ])
    );
    anna.click("#settings-close").await;
    anna.click("#drive-open").await;
    anna.sees("The drive is empty.").await;
    assert_eq!(
        anna.js("document.querySelector('#image-choose').checkVisibility()")
            .await,
        false
    );
    anna.js("document.querySelector('#drive').hidePopover()")
        .await;

    // Now she only watches, at once and without a new login.
    t.click("[aria-label=\"Change Anna\"]").await;
    t.click("#set-custom").await;
    t.until("document.querySelector('#right-power').checked")
        .await;
    t.size(360, 740, true).await;
    t.fits(360).await;
    t.picture("phone-user-change").await;
    t.size(1280, 800, false).await;
    t.click("#right-watch").await;
    t.until("!document.querySelector('#right-power').checked")
        .await;
    t.click("#right-watch").await;
    t.write("#user-password", PASSWORD).await;
    t.click("#user button.main").await;
    anna.until("!document.querySelector('#keys-open').checkVisibility()")
        .await;
    anna.sees("1280 \u{d7} 720").await;
    anna.until("!document.querySelector('#watching').checkVisibility()")
        .await;
    anna.picture("viewer").await;

    // The last administrator cannot give that up.
    t.sees("Viewer").await;
    t.click("[aria-label=\"Change admin\"]").await;
    t.click("#set-viewer").await;
    t.write("#user-password", PASSWORD).await;
    t.click("#user button.main").await;
    t.sees("There must be another administrator first.").await;
    t.click("#user-cancel").await;

    t.click("[aria-label=\"Change Anna\"]").await;
    t.write("#user-password", PASSWORD).await;
    t.click("#user-delete").await;
    t.sees("Really delete this user").await;
    t.click("#user-delete").await;
    t.until("document.querySelector('[aria-label=\"Change Anna\"]') === null")
        .await;
    anna.until("document.querySelector('#login').checkVisibility()")
        .await;
    t.no_errors(&["403 (Forbidden)", "409 (Conflict)"]);
    anna.no_errors(&[]);
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn a_person_logs_in_with_codes_from_an_app() {
    let server = Server::start();
    let mut t = Tab::open(&server, &[]).await;
    t.setup().await;
    t.dark(false).await;
    t.settings("account").await;
    t.sees("Two-factor authentication is off.").await;
    t.click("#codes-open").await;
    t.write("#codes-new-password", PASSWORD).await;
    t.click("#codes-new button.main").await;
    t.until("document.querySelector('#codes-picture svg') !== null")
        .await;
    t.js("document.querySelector('#codes').scrollIntoView()")
        .await;
    t.picture("codes-app").await;
    let secret = t
        .js("document.querySelector('#codes-key').textContent")
        .await;
    let secret = secret.as_str().unwrap().replace(' ', "");
    t.write("#codes-code", "000000").await;
    t.click("#codes-check button.main").await;
    t.sees("This code is not right.").await;
    t.js("document.querySelector('#codes-code').value = ''")
        .await;
    t.write("#codes-code", &code_of(&secret, 0)).await;
    t.click("#codes-check button.main").await;
    t.sees("You have 10 recovery codes left.").await;
    t.picture("codes-recovery").await;
    let recovery = t
        .js("document.querySelector('#codes-recovery li').textContent")
        .await;
    t.click("#codes-done").await;
    let left = "document.querySelector('#codes-key').textContent + document.querySelector('#codes-recovery').textContent";
    assert_eq!(t.js(left).await, "");
    t.click("#logout").await;

    let code = async |t: &mut Tab, code: &str| {
        t.write("#login-code", code).await;
        t.click("#login button.main").await;
    };
    let hidden = "!document.querySelector('#login-code').checkVisibility()";
    t.until("document.querySelector('#login').checkVisibility()")
        .await;
    t.until(hidden).await;
    t.write("#login-password", PASSWORD).await;
    t.click("#login button.main").await;
    t.sees("Code from your authenticator app").await;
    t.picture("login-code").await;
    code(&mut t, "000000").await;
    t.sees("This code is not right.").await;
    code(&mut t, &code_of(&secret, 1)).await;
    t.sees("1280 \u{d7} 720").await;

    // And without the phone. The field is not there before the password was right.
    t.settings("account").await;
    t.click("#logout").await;
    t.until("document.querySelector('#login').checkVisibility()")
        .await;
    t.until(hidden).await;
    t.write("#login-password", PASSWORD).await;
    t.click("#login button.main").await;
    t.until("document.querySelector('#login-code').checkVisibility()")
        .await;
    code(&mut t, recovery.as_str().unwrap()).await;
    t.sees("1280 \u{d7} 720").await;
    t.settings("account").await;
    t.sees("You have 9 recovery codes left.").await;
    t.size(390, 844, true).await;
    t.click("[aria-controls=codes-end]").await;
    t.sees("Turn two-factor authentication off?").await;
    t.js("document.querySelector('#codes').scrollIntoView()")
        .await;
    t.fits(390).await;
    t.picture("codes-phone").await;
    t.write("#codes-end-password", PASSWORD).await;
    t.click("#codes-end button.danger").await;
    t.sees("Two-factor authentication is off.").await;
    t.no_errors(&["403 (Forbidden)"]);
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn a_person_lets_an_agent_in() {
    let server = Server::start();
    let mut t = Tab::open(&server, &[]).await;
    t.setup().await;
    t.settings("agents").await;
    t.sees("so no program can use this device").await;
    assert_eq!(
        t.js("document.querySelector('#token-part').checkVisibility()")
            .await,
        false
    );
    t.unfold("#agents-allow").await;
    t.write("#agents-password", "not my password").await;
    t.click("#agents-allow button").await;
    t.sees("The password is not right.").await;
    t.js("document.querySelector('#agents-password').value = ''")
        .await;
    t.write("#agents-password", PASSWORD).await;
    t.click("#agents-allow button").await;
    t.sees("Programs with a token can use this device.").await;

    t.sees("You have no tokens.").await;
    t.click("#token-new").await;
    t.write("#token-name", "Claude on my laptop").await;
    t.write("#token-password", PASSWORD).await;
    t.dark(false).await;
    t.picture("token-new").await;
    t.click("#token button.main").await;
    t.sees("You cannot see it again.").await;
    t.sees("not used since the device started").await;
    let token = t
        .js("document.querySelector('#token-secret').textContent")
        .await;
    let token = token.as_str().unwrap().to_owned();
    assert!(token.starts_with("gluur_") && token.len() == 70);
    t.sees(&format!("/mcp --header \"Authorization: Bearer {token}\""))
        .await;
    t.picture("token-made").await;
    t.size(360, 740, true).await;
    t.fits(360).await;
    t.js("document.querySelector('#token-fresh').scrollIntoView()")
        .await;
    t.picture("phone-token-made").await;

    // The part about the certificate is open now, and the file is exactly the certificate.
    t.js("document.querySelector('#trust').scrollIntoView()")
        .await;
    t.picture("phone-trust").await;
    t.size(320, 640, true).await;
    t.fits(320).await;
    t.size(1280, 800, false).await;
    t.sees("Do these steps once on each computer with Claude Code.")
        .await;
    t.sees("This certificate is not for 127.0.0.1, so Claude Code cannot use that address. Use one of these in the command: gluur.local,").await;
    t.picture("trust").await;
    let folder = server.dir.0.join("saved");
    std::fs::create_dir(&folder).unwrap();
    let p = json!({ "behavior": "allow", "downloadPath": folder });
    t.call("Page.setDownloadBehavior", p).await;
    t.click("#trust-get").await;
    let file = folder.join("gluur.pem");
    let end = Instant::now() + Duration::from_secs(10);
    while !file.exists() && Instant::now() < end {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let saved = std::fs::read_to_string(&file).unwrap();
    let ours = std::fs::read_to_string(server.dir.0.join("web/device-certificate.pem")).unwrap();
    assert!(ours.replace('\r', "").ends_with(&saved) && saved.starts_with("-----BEGIN CERT"));
    let print = t
        .js("document.querySelector('#trust-print').textContent")
        .await;
    assert_eq!(print.as_str().unwrap().len(), 95);
    // It is for `gluur.local`, for a name with a star too, but not for more than one part.
    let here = "import('/source/names.js').then(({ isFor }) => [['gluur.local', 'GLUUR.local'], ['*.example.org', 'kvm.example.org'], ['*.example.org', 'a.b.example.org'], ['*.example.org', 'example.org'], ['2001:db8::1', '[2001:db8::1]']].map(([n, h]) => isFor(n, h)))";
    assert_eq!(t.js(here).await, json!([true, true, false, false, true]));

    // It works, and the person sees that and takes control back.
    let use_it = async |body: Value| {
        let r = hyper::Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("authorization", format!("Bearer {token}"));
        let r = r.body(body.to_string().into()).unwrap();
        server.client().send(r).await.status()
    };
    let take = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "take_control" } });
    assert_eq!(use_it(take.clone()).await, hyper::StatusCode::OK);
    t.click("#token-done").await;
    t.until("!document.querySelector('#token-secret').textContent")
        .await;
    t.click("#settings-close").await;
    t.sees("A program controls the computer (token \u{201c}Claude on my laptop\u{201d}).")
        .await;
    // The program says what it is. It can say anything, and that is only text.
    let called = |name: &str| json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": { "name": name, "version": "1" } } });
    for (name, shown) in [
        (
            "<b>\u{202e}you</b>",
            "<b>you</b> controls the computer (token \u{201c}Claude on my laptop\u{201d}).",
        ),
        (
            "claude-code",
            "Claude controls the computer (token \u{201c}Claude on my laptop\u{201d}).",
        ),
    ] {
        use_it(called(name)).await;
        use_it(take.clone()).await;
        t.sees(shown).await;
    }
    assert_eq!(
        t.js("document.querySelector('#watching b')").await,
        Value::Null
    );
    t.picture("agent-controls").await;
    // When it lets go, this page has control again.
    let release = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "release_control" } });
    use_it(release).await;
    t.sees("Claude is done. You control the computer again.")
        .await;
    t.picture("agent-done").await;
    t.until("!document.querySelector('#keys-open').disabled && !document.querySelector('#watching').checkVisibility()")
        .await;
    use_it(take.clone()).await;
    t.sees("Claude controls the computer").await;
    t.click("#take-control").await;
    t.until("!document.querySelector('#keys-open').disabled")
        .await;

    t.settings("agents").await;
    t.sees("In use").await;
    t.click("[aria-label=\"Delete the token Claude on my laptop\"]")
        .await;
    t.sees("Delete the token \u{201c}Claude on my laptop\u{201d}?")
        .await;
    t.click("#token-gone-cancel").await;
    t.click("[aria-label=\"Delete the token Claude on my laptop\"]")
        .await;
    t.click("#token-gone button.danger").await;
    t.until("!document.querySelector('#tokens').children.length")
        .await;
    assert_eq!(use_it(take).await, hyper::StatusCode::UNAUTHORIZED);
    t.click("#agents-off button").await;
    t.sees("so no program can use this device").await;
    t.no_errors(&["403 (Forbidden)"]);
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn a_person_chooses_the_quality() {
    let server = Server::start();
    let mut t = Tab::open(&server, &[]).await;
    t.setup().await;
    // Near the rate: this is about the choice, and a busy machine misses a picture now and then. The ranges do not touch.
    let shows = |fps: u32| {
        format!(
            "Math.abs(Number(/, (\\d+) pictures/.exec(document.querySelector('#status').textContent)?.[1]) - {fps}) <= {}",
            fps / 8 + 1
        )
    };
    t.until(&shows(30)).await;
    t.settings("video").await;
    t.until("document.querySelector('#quality-sharp').checked")
        .await;
    t.picture("quality").await;
    for (name, fps) in [("smooth", 60), ("slow", 10), ("sharp", 30), ("slow", 10)] {
        t.click(&format!("#quality-{name}")).await;
        t.until(&shows(fps)).await;
        // The picture goes on in the same video.
        t.js("window.before = document.querySelector('video').currentTime")
            .await;
        t.until("document.querySelector('video').currentTime > window.before + 0.5")
            .await;
    }

    // Who only watches sees it and cannot change it.
    let mut other = server.client();
    assert_eq!(other.login(PASSWORD).await.0, hyper::StatusCode::OK);
    let mut page = other.page().await;
    page.send(Message::text(r#"{"type":"control"}"#))
        .await
        .unwrap();
    t.sees("Only the browser that controls the computer can change this.")
        .await;
    t.until("document.querySelector('#quality-smooth').matches(':disabled') && document.querySelector('#quality-slow').checked")
        .await;
    t.size(360, 740, true).await;
    t.fits(360).await;
    t.picture("phone-quality-watching").await;
    t.no_errors(&[]);
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn a_person_chooses_when_the_screen_of_the_device_turns_off() {
    let server = Server::with(&["--screen-minute", "400"]);
    let mut t = Tab::open(&server, &[]).await;
    t.setup().await;
    t.settings("device").await;
    t.sees("Turn it off after").await;
    t.until("document.querySelector('#panel-minutes').value === '5'")
        .await;
    let choose = |n: u32| {
        format!(
            "(() => {{ const s = document.querySelector('#panel-minutes'); s.value = '{n}'; s.dispatchEvent(new Event('change')); }})()"
        )
    };
    t.sees("It turns on again when somebody logs in").await;
    let ons = || {
        let all = common::lines(&server.dir.0.join("sim/sim-display.log"));
        let dark = all.last().is_some_and(|l| l == "off");
        (all.iter().filter(|l| *l == "on").count(), dark)
    };
    let before = eventually("it is dark", || Some(ons()).filter(|o| o.1).map(|o| o.0));
    t.js("document.querySelector('#panel-on').click()").await;
    eventually("it is lit again", || (ons().0 > before).then_some(()));
    t.js(&choose(0)).await;
    t.sees("burns into this kind of screen").await;
    let file = server.dir.0.join("web/screen");
    let stored = |text: &str| {
        eventually(&format!("stored: {text}"), || {
            (std::fs::read_to_string(&file).unwrap_or_default() == text).then_some(())
        });
    };
    stored("0\n");
    t.js("document.querySelector('#panel').scrollIntoView()")
        .await;
    t.picture("screen-of-the-device").await;
    t.size(360, 740, true).await;
    t.fits(360).await;
    t.js(&choose(15)).await;
    stored("15\n");
    t.until("!document.querySelector('#panel-burn').checkVisibility()")
        .await;
    t.no_errors(&[]);

    // A device without a screen says nothing about it.
    let server = Server::with(&["--screen", "off"]);
    let mut t = Tab::open(&server, &[]).await;
    t.setup().await;
    t.settings("device").await;
    t.sees("Certificate").await;
    t.until("!document.querySelector('#panel').checkVisibility()")
        .await;
    t.no_errors(&[]);
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn a_person_keeps_the_screen_of_the_computer_on() {
    let server = Server::start();
    let mut t = Tab::open(&server, &[]).await;
    t.setup().await;
    t.settings("device").await;
    t.sees("Keep the screen of the computer on").await;
    t.until("!document.querySelector('#mouse-wiggle').checked")
        .await;
    t.js("document.querySelector('#mouse-wiggle').click()")
        .await;
    let file = server.dir.0.join("web/mouse-wiggle");
    eventually("stored", || {
        (std::fs::read_to_string(&file).unwrap_or_default() == "on\n").then_some(())
    });
    t.js("document.querySelector('#mouse').scrollIntoView()")
        .await;
    t.picture("mouse-wiggle").await;
    t.size(360, 740, true).await;
    t.fits(360).await;
    t.no_errors(&[]);
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn a_person_allows_the_power_buttons_on_a_touch_screen() {
    let server = Server::with(&["--board", "sim-touch"]);
    let mut t = Tab::open(&server, &[]).await;
    t.setup().await;
    t.settings("device").await;
    t.sees("Touch the screen to turn it on again.").await;
    t.sees("Power buttons on the screen").await;
    t.until("!document.querySelector('#panel-power').checked && !document.querySelector('#panel-alone').checkVisibility()")
        .await;
    t.js("document.querySelector('#panel-power').click()").await;
    let file = server.dir.0.join("web/screen-power");
    eventually("stored", || {
        (std::fs::read_to_string(&file).unwrap_or_default() == "on\n").then_some(())
    });
    t.js("document.querySelector('#panel').scrollIntoView()")
        .await;
    t.picture("touch-screen-of-the-device").await;
    t.size(360, 740, true).await;
    t.fits(360).await;
    t.no_errors(&[]);

    // Another device has only a small button.
    let server = Server::start();
    let mut t = Tab::open(&server, &[]).await;
    t.setup().await;
    t.settings("device").await;
    t.sees("Turn it off after").await;
    t.until("!document.querySelector('#panel-power').checkVisibility() && !document.querySelector('#panel-touch').checkVisibility()")
        .await;
    t.no_errors(&[]);
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn a_phone_fits_and_touch_works() {
    let server = Server::start();
    let mut t = Tab::open(&server, &["--touch-events=enabled"]).await;
    t.size(360, 740, true).await;
    t.dark(true).await;
    t.sees("Set up this device").await;
    t.fits(360).await;
    t.picture("phone-setup-dark").await;
    t.setup().await;
    t.fits(360).await;
    t.picture("phone-live").await;
    // A tap in the middle.
    let at = t.js("(() => { const b = document.querySelector('#stage').getBoundingClientRect(); return [b.x + b.width / 2, b.y + b.height / 2]; })()").await;
    let point = json!([{ "x": at[0], "y": at[1] }]);
    t.call(
        "Input.dispatchTouchEvent",
        json!({ "type": "touchStart", "touchPoints": point }),
    )
    .await;
    t.call(
        "Input.dispatchTouchEvent",
        json!({ "type": "touchEnd", "touchPoints": [] }),
    )
    .await;
    // The keyboard of the phone.
    t.js("document.querySelector('#typing').focus()").await;
    t.call("Input.insertText", json!({ "text": "Hi" })).await;
    recorded(&server, "mouse 01 16384 16384 0");
    recorded(&server, "keyboard 02 0b");
    recorded(&server, "keyboard 00 0c");
    t.click("#keys-open").await;
    t.fits(360).await;
    t.picture("phone-keys-dark").await;
    t.js("document.querySelector('#keys').hidePopover()").await;
    t.click("#power-open").await;
    t.sees("Computer on").await;
    t.fits(360).await;
    t.picture("phone-power-dark").await;
    t.js("document.querySelector('#power').hidePopover()").await;
    t.click("#settings-open").await;
    t.sees("Log out").await;
    t.until("!document.querySelector('#pages').checkVisibility()")
        .await;
    t.fits(360).await;
    t.picture("phone-settings-dark").await;
    for page in [
        "video", "account", "users", "agents", "network", "device", "updates",
    ] {
        t.settings(page).await;
        t.fits(360).await;
        t.picture(&format!("phone-settings-{page}-dark")).await;
    }
    t.no_errors(&[]);
}

/// The buttons over the picture have icons. Without room for the words, these are still there for screen readers and the mouse.
#[tokio::test]
#[ignore = "needs a browser"]
async fn the_bar_fits_and_every_button_has_a_name() {
    let server = Server::start();
    let mut t = Tab::open(&server, &[]).await;
    t.dark(false).await;
    t.setup().await;
    t.sees("1280 \u{d7} 720").await;
    t.until("!document.querySelector('#keys-open').disabled")
        .await;
    t.js("document.querySelector('#settings-news').hidden = false")
        .await;
    let bar = "(() => [...document.querySelectorAll('.tools button')].filter((b) => b.checkVisibility()).map((b) => {
        const r = b.getBoundingClientRect(), i = b.querySelector('svg').getBoundingClientRect(), w = b.querySelector('.word').getBoundingClientRect();
        const inside = i.left >= r.left && i.right <= r.right && i.top >= r.top && i.bottom <= r.bottom && r.right <= innerWidth && r.left >= 0;
        return { name: b.querySelector('.word').textContent, title: b.title, word: w.width > 2, inside, width: r.width, height: r.height }; }))()";
    for (width, touch) in [
        (320, true),
        (360, true),
        (390, true),
        (480, false),
        (700, false),
        (820, true),
        (896, false),
        (897, false),
        (1024, true),
        (1280, false),
    ] {
        t.size(width, 760, touch).await;
        t.fits(width).await;
        let words = width > 896;
        let mut names = vec!["Keys", "Power", "Disk"];
        if touch {
            names.insert(0, "Keyboard");
        } else {
            names.push("Full screen");
        }
        names.push("Settings");
        // The browser tells the page of the new width a moment later.
        t.until(&format!(
            "{bar}.every((b) => b.word === {words} && (b.title === '') === {words})"
        ))
        .await;
        let all = t.js(bar).await;
        let all = all.as_array().unwrap();
        let said: Vec<_> = all.iter().map(|b| b["name"].as_str().unwrap()).collect();
        assert_eq!(said, names, "{width}");
        for b in all {
            assert_eq!(b["inside"], true, "{width} {b}");
            assert_eq!(
                b["title"].as_str().unwrap(),
                if words {
                    ""
                } else {
                    b["name"].as_str().unwrap()
                }
            );
            let (w, h) = (b["width"].as_f64().unwrap(), b["height"].as_f64().unwrap());
            assert!(
                w >= 44.0 && h >= if touch { 44.0 } else { 36.0 },
                "{width} {b}"
            );
        }
        for dark in [false, true] {
            t.dark(dark).await;
            let light = if dark { "dark" } else { "light" };
            t.picture(&format!("bar-{width}-{light}")).await;
        }
    }

    // What a screen reader says, with only the icons.
    t.size(700, 760, false).await;
    let tree = t.call("Accessibility.getFullAXTree", json!({})).await;
    let buttons: Vec<_> = tree["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|n| n["role"]["value"] == "button" && n["ignored"] != true)
        .map(|n| n["name"]["value"].as_str().unwrap_or_default())
        .collect();
    for name in ["Keys", "Power", "Disk", "Full screen"] {
        assert!(buttons.contains(&name), "{name} {buttons:?}");
    }
    assert!(
        buttons
            .iter()
            .any(|b| b.starts_with("Settings") && b.ends_with(": there is a new version")),
        "{buttons:?}"
    );

    // With the keys of the keyboard the frame around the button is there.
    t.js("document.querySelector('#keys-open').focus({ focusVisible: true })")
        .await;
    t.picture("bar-focus").await;
    t.click("#fullscreen").await;
    t.until("document.fullscreenElement !== null && document.querySelector('#fullscreen').title === 'Leave full screen'")
        .await;
    t.until("document.querySelector('.smaller').checkVisibility() && !document.querySelector('.larger').checkVisibility()")
        .await;
    t.picture("bar-leave").await;
    t.click("#fullscreen").await;
    t.until("document.fullscreenElement === null && document.querySelector('#fullscreen').title === 'Full screen'")
        .await;
    t.no_errors(&[]);
}

/// A keyboard on the screen: each key, modifiers, moving it, and that nothing stays down.
#[tokio::test]
#[ignore = "needs a browser"]
async fn a_keyboard_on_the_screen_types_and_moves() {
    let server = Server::start();
    let c = server.owner().await;
    let mut t = Tab::open(&server, &["--touch-events=enabled"]).await;
    t.dark(false).await;
    t.write("#login-name", "admin").await;
    t.write("#login-password", PASSWORD).await;
    t.click("#login button").await;
    t.sees("1280 \u{d7} 720").await;
    let there = "document.querySelector('#board').checkVisibility()";
    let focus = "document.activeElement === document.querySelector('#stage')";
    t.click("#keys-open").await;
    t.picture("board-menu").await;
    t.click("#board-open").await;
    t.until(&format!("{there} && {focus}")).await;
    t.picture("board-wide").await;
    // What is held is repeated each second, and that is no other key.
    let keyboard = || {
        let mut all = server.typed();
        all.retain(|l| l.starts_with("keyboard"));
        all.dedup();
        all
    };
    let last = |n: usize, wanted: &[&str]| {
        eventually(&format!("{wanted:?} after {n}: {:?}", keyboard()), || {
            (keyboard().get(n..)? == wanted).then_some(())
        });
    };
    let key = |k: &str| format!("#board [data-key={k}]");

    t.click(&key("KeyA")).await;
    t.click(&key("Digit5")).await;
    last(
        0,
        &[
            "keyboard 00 04",
            "keyboard 00",
            "keyboard 00 22",
            "keyboard 00",
        ],
    );
    assert_eq!(t.js(focus).await, true);
    // A modifier is down until the next key goes up. The mouse may move meanwhile.
    t.click(&key("ControlLeft")).await;
    t.mouse("mouseMoved", &json!([300, 200]), 0).await;
    t.click(&key("ShiftLeft")).await;
    t.picture("board-latched").await;
    t.click(&key("KeyC")).await;
    last(
        4,
        &[
            "keyboard 01",
            "keyboard 03",
            "keyboard 03 06",
            "keyboard 03",
            "keyboard 00",
        ],
    );
    // Alone, as for the start menu.
    t.click(&key("MetaLeft")).await;
    t.click(&key("MetaLeft")).await;
    last(9, &["keyboard 08", "keyboard 00"]);
    // With a click.
    t.click(&key("ControlRight")).await;
    let at = json!([300, 200]);
    t.mouse("mousePressed", &at, 1).await;
    t.mouse("mouseReleased", &at, 0).await;
    last(11, &["keyboard 10", "keyboard 00"]);

    // Every key exists in the table, and each arrives once.
    let codes = t
        .js("[...document.querySelectorAll('#board [data-key]')].map((b) => b.dataset.key)")
        .await;
    let codes: Vec<_> = codes
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap().to_owned())
        .collect();
    assert_eq!(codes.len(), 86);
    let before = keyboard().len();
    let all = "for (const b of document.querySelectorAll('#board [data-key]')) { b.click(); if (/^(Control|Shift|Alt|Meta)/.test(b.dataset.key)) b.click(); }";
    t.js(all).await;
    eventually("all keys", || {
        (keyboard().len() == before + 2 * 86).then_some(())
    });
    let mut seen = keyboard()[before..]
        .iter()
        .step_by(2)
        .cloned()
        .collect::<Vec<_>>();
    assert!(
        keyboard()[before..]
            .iter()
            .skip(1)
            .step_by(2)
            .all(|l| l == "keyboard 00")
    );
    seen.sort();
    seen.dedup();
    assert_eq!(seen.len(), 86);

    // It is dragged by its title, jumps to an edge that is near, and stays there with another window.
    let place = "(() => { const b = document.querySelector('#board').getBoundingClientRect(), s = document.querySelector('#stage').getBoundingClientRect(); return [b.left - s.left, b.top - s.top, s.right - b.right, s.bottom - b.bottom].map(Math.round); })()";
    let handle = "(() => { const b = document.querySelector('#board-title').getBoundingClientRect(); return [b.left + 5, b.top + 5]; })()";
    let p = t.js(place).await;
    assert_eq!(p[3], 0, "it begins at the lower edge: {p}");
    assert!(
        (p[0].as_i64().unwrap() - p[2].as_i64().unwrap()).abs() <= 1,
        "{p}"
    );
    for (dx, dy, edges) in [
        (-1000, -100, [true, false, false, false]),
        (2000, -2000, [false, true, true, false]),
        // Near is enough.
        (-20, 20, [false, true, true, false]),
        (-100, 150, [false, false, false, false]),
        (0, 2000, [false, false, false, true]),
        (-2000, 0, [true, false, false, true]),
    ] {
        let from = t.js(handle).await;
        let to = json!([
            from[0].as_f64().unwrap() + f64::from(dx),
            from[1].as_f64().unwrap() + f64::from(dy)
        ]);
        t.mouse("mousePressed", &from, 1).await;
        t.mouse("mouseMoved", &to, 1).await;
        t.mouse("mouseReleased", &to, 0).await;
        let p = t.js(place).await;
        let at: Vec<_> = p
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n.as_i64().unwrap())
            .collect();
        assert!(at.iter().all(|n| *n >= 0), "it sticks out: {p}");
        assert_eq!(at.iter().map(|n| *n == 0).collect::<Vec<_>>(), edges, "{p}");
        if edges == [false; 4] {
            t.picture("board-free").await;
        }
    }
    let corner = format!("{place}[0] === 0 && {place}[3] === 0");
    for (width, height) in [(1600, 1000), (900, 600), (1280, 800)] {
        t.size(width, height, false).await;
        t.until(&corner).await;
        t.fits(width).await;
    }
    // And with the arrow keys.
    t.js("document.querySelector('#board-move').focus()").await;
    let count = keyboard().len();
    t.key("keyDown", "ArrowUp", "ArrowUp", 0).await;
    t.key("keyDown", "ArrowRight", "ArrowRight", 0).await;
    assert_eq!(t.js(place).await.as_array().unwrap()[..2][0], 32);
    assert_eq!(t.js(place).await[3], 32);
    assert_eq!(keyboard().len(), count);
    t.js("document.querySelector('#stage').focus()").await;

    // Somebody else takes control while a key is down. It goes away, and comes back with control.
    let at = t.js(&format!("(() => {{ const b = document.querySelector('{}').getBoundingClientRect(); return [b.left + 5, b.top + 5]; }})()", key("KeyX"))).await;
    t.click(&key("AltLeft")).await;
    t.mouse("mousePressed", &at, 1).await;
    recorded(&server, "keyboard 04 1b");
    let mut page = c.page().await;
    common::ask(&mut page, json!({ "type": "control" })).await;
    t.until(&format!("!{there}")).await;
    t.mouse("mouseReleased", &at, 0).await;
    eventually("everything is released", || {
        server.record().ends_with("release\n").then_some(())
    });
    t.click("#take-control").await;
    t.until(there).await;
    assert_eq!(
        t.js("document.querySelectorAll('#board .down, #board [aria-pressed=true]:not([data-key$=Lock])').length")
            .await,
        0
    );

    // A key that is down there does not stop a pasted text.
    t.click(&key("ShiftLeft")).await;
    t.open_paste().await;
    t.write("#paste-text", "ab").await;
    // All keys were pressed above, so Caps Lock is on, and the page shows what the computer says.
    let lock = |on: bool| {
        format!(
            "document.querySelector('#board [data-key=CapsLock]').ariaPressed === '{on}' && document.querySelector('#caps-on').hidden === {}",
            !on
        )
    };
    t.until(&lock(true)).await;
    t.sees("Caps Lock is on: Gluur switches it off while it types.")
        .await;
    t.picture("caps-paste").await;
    let count = keyboard().len();
    t.click("#paste-type").await;
    t.sees("2 characters typed.").await;
    last(
        count,
        &[
            "keyboard 00 39",
            "keyboard 00",
            "keyboard 00 04",
            "keyboard 00",
            "keyboard 00 05",
            "keyboard 00",
            "keyboard 00 39",
            "keyboard 00",
        ],
    );
    t.until(&lock(true)).await;
    t.click("#paste-back").await;
    t.sees("Caps Lock is on.").await;
    t.picture("caps-keys").await;
    t.click("#keys-open").await;
    t.click(&key("CapsLock")).await;
    t.until(&lock(false)).await;
    let hint = "document.querySelector('#paste-hint').innerText";
    t.open_paste().await;
    assert!(!t.js(hint).await.as_str().unwrap().contains("Caps Lock"));
    server.lights("no ");
    t.until(&format!("{hint}.includes('and Caps Lock must be off') && document.querySelector('#board [data-key=CapsLock]').ariaPressed === null")).await;
    server.lights("yes");
    t.js("document.querySelector('#paste').hidePopover()").await;
    // The place is still known after the page was loaded again.
    t.call("Page.reload", json!({})).await;
    t.sees("1280 \u{d7} 720").await;
    t.until("!document.querySelector('#keys-open')?.disabled")
        .await;
    assert_eq!(t.js(there).await, false);
    t.click("#keys-open").await;
    t.click("#board-open").await;
    t.until(&format!("{place}[0] === 32 && {place}[3] === 32"))
        .await;

    // On a phone it has two sides. Each key is large enough to hit.
    for (width, height) in [(360, 740), (320, 568), (740, 360)] {
        t.size(width, height, true).await;
        // The page moves it when it hears of the new size.
        t.until(&format!("{place}.every((n) => n >= 0)")).await;
        t.fits(width).await;
        t.picture(&format!("board-phone-{width}")).await;
        let p = t.js(place).await;
        assert!(
            p.as_array()
                .unwrap()
                .iter()
                .all(|n| n.as_i64().unwrap() >= 0),
            "{width}: {p}"
        );
    }
    // A phone on its side has the camera at one end, and round corners. Nothing of the keyboard is there.
    let safe = |side: u32| {
        format!(
            "for (const n of ['left', 'right']) document.documentElement.style.setProperty(`--safe-${{n}}`, '{side}px')"
        )
    };
    t.size(874, 300, true).await;
    t.js(&safe(59)).await;
    t.until("(() => { const b = document.querySelector('#board').getBoundingClientRect(), s = document.querySelector('#stage').getBoundingClientRect(); return b.left >= 59 && b.right <= innerWidth - 59 && b.top >= s.top && b.bottom <= innerHeight; })()")
        .await;
    t.picture("board-phone-camera").await;
    t.click("#keys-open").await;
    t.until("document.querySelector('#keys').getBoundingClientRect().right <= innerWidth - 59")
        .await;
    t.click("#keys-open").await;
    t.js(&safe(0)).await;
    t.size(360, 740, true).await;
    t.until("document.querySelectorAll('#board [data-key]').length < 60")
        .await;
    let small = "[...document.querySelectorAll('#board [data-key]')].filter((b) => { const r = b.getBoundingClientRect(); return r.width < 28 || r.height < 44; }).length";
    assert_eq!(t.js(small).await, 0);
    t.click(&key("ControlLeft")).await;
    t.click(&key("side")).await;
    t.picture("board-phone-side").await;
    assert_eq!(t.js(small).await, 0);
    let count = keyboard().len();
    t.click(&key("F5")).await;
    last(count, &["keyboard 01 3e", "keyboard 01", "keyboard 00"]);
    t.click("#board-close").await;
    t.until(&format!("!{there}")).await;

    // The first two buttons of the panel are there without scrolling.
    let menu = "['board-open', 'paste-open'].every((id) => { const b = document.getElementById(id).getBoundingClientRect(), k = document.querySelector('#keys').getBoundingClientRect(), e = document.getElementById(id); return b.height < 50 && e.scrollWidth <= e.clientWidth && [...e.children].every((c) => c.getBoundingClientRect().height < 30) && b.top >= k.top && b.bottom <= k.bottom && b.top >= 0 && b.bottom <= innerHeight; }) && document.querySelector('#keys').scrollTop === 0";
    for (width, height, phone) in [
        (360, 740, true),
        (320, 568, true),
        (740, 360, true),
        (390, 844, true),
        (1280, 800, false),
    ] {
        t.size(width, height, phone).await;
        t.click("#keys-open").await;
        t.until(menu).await;
        t.fits(width).await;
        assert_eq!(
            t.js("document.querySelector('#board-open').ariaLabel")
                .await,
            "Show keyboard"
        );
        t.picture(&format!("keys-{width}")).await;
        t.click("#keys-open").await;
        t.until("!document.querySelector('#keys').matches(':popover-open')")
            .await;
    }

    // The letters are those of the layout that somebody chose, here or for a pasted text. The numbers that are sent stay the same.
    t.click("#keys-open").await;
    t.click("#board-open").await;
    let choose = |id: &str| {
        format!(
            "{{ const s = document.querySelector('#board-layout'); s.value = '{id}'; s.dispatchEvent(new Event('change')); }}"
        )
    };
    let sign = |code: &str| {
        format!(
            "[...document.querySelector('{}').children].map((e) => e.textContent).join(' ')",
            key(code)
        )
    };
    // Nothing sticks out of its key or lies on another one.
    let good = "(() => { const all = [...document.querySelectorAll('#board [data-key]')].map((b) => [b, b.getBoundingClientRect()]); const bad = []; for (const [b, r] of all) { if (r.width < 24 || b.scrollWidth > b.clientWidth + 1 || b.scrollHeight > b.clientHeight + 1) bad.push(b.dataset.key); for (const [c, q] of all) if (b !== c && r.left < q.right - .5 && q.left < r.right - .5 && r.top < q.bottom - .5 && q.top < r.bottom - .5) bad.push(b.dataset.key + c.dataset.key); } return bad; })()";
    let layouts = t
        .js("[...document.querySelector('#board-layout').options].map((o) => o.value)")
        .await;
    assert_eq!(layouts.as_array().unwrap().len(), 8);
    for one in layouts.as_array().unwrap() {
        let id = one.as_str().unwrap();
        t.js(&choose(id)).await;
        assert_eq!(
            t.js("document.querySelector('#paste-layout').value").await,
            id
        );
        t.size(1280, 800, false).await;
        t.until("document.querySelector('#board [data-key=F12]') !== null && document.querySelector('#board [data-key=PrintScreen]') !== null").await;
        assert_eq!(t.js(good).await, json!([]), "{id}");
        assert_eq!(
            t.js("document.querySelectorAll('#board [data-key]').length")
                .await,
            if id == "us" { 86 } else { 87 }
        );
        t.picture(&format!("board-{id}-wide")).await;
        t.size(390, 844, true).await;
        t.until("document.querySelector('#board [data-key=side]') !== null")
            .await;
        t.fits(390).await;
        // Each key of the wide one is on one of the two sides, but for five that a phone has no room for.
        let mut seen = Vec::new();
        if t.js("document.querySelector('#board [data-key=KeyA]') === null")
            .await
            == true
        {
            t.click(&key("side")).await;
        }
        for side in ["letters", "signs"] {
            assert_eq!(t.js(good).await, json!([]), "{id} {side}");
            t.picture(&format!("board-{id}-phone-{side}")).await;
            let codes = t
                .js("[...document.querySelectorAll('#board [data-key]')].map((b) => b.dataset.key)")
                .await;
            seen.extend(
                codes
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|c| c.as_str().unwrap().to_owned()),
            );
            t.click(&key("side")).await;
        }
        seen.sort();
        seen.dedup();
        let signs = "import('/source/layouts.js').then(({ LAYOUTS }) => LAYOUTS[document.querySelector('#board-layout').value].keys[0].join('').replaceAll(' ', '').length)";
        let named = [
            "Key", "Digit", "Bracket", "Backs", "Backq", "Intl", "Minus", "Equal", "Semi", "Quote",
            "Comma", "Period", "Slash",
        ];
        let there = seen
            .iter()
            .filter(|c| *c != "Backspace" && named.iter().any(|n| c.starts_with(n)))
            .count();
        assert_eq!(t.js(signs).await, there, "{id}");
        t.size(320, 568, true).await;
        t.fits(320).await;
    }
    t.size(1280, 800, false).await;
    t.js(&choose("de")).await;
    t.until("document.querySelector('#board [data-key=IntlBackslash]') !== null && document.querySelector('#board [data-key=F12]') !== null").await;
    for (code, signs) in [
        ("KeyY", "Z"),
        ("KeyQ", "Q @"),
        ("Digit7", "/ 7 {"),
        ("BracketLeft", "\u{dc}"),
        ("IntlBackslash", "> < |"),
        ("Backslash", "' #"),
    ] {
        assert_eq!(t.js(&sign(code)).await, signs);
    }
    let count = keyboard().len();
    t.click(&key("KeyY")).await;
    t.click(&key("AltRight")).await;
    t.click(&key("IntlBackslash")).await;
    last(
        count,
        &[
            "keyboard 00 1c",
            "keyboard 00",
            "keyboard 40",
            "keyboard 40 64",
            "keyboard 40",
            "keyboard 00",
        ],
    );
    t.click(&key("Enter")).await;
    t.call("Page.reload", json!({})).await;
    t.sees("1280 \u{d7} 720").await;
    t.until("document.querySelector('#board-layout')?.value === 'de' && document.querySelector('#paste-layout')?.value === 'de'")
        .await;
    t.no_errors(&[]);
}

async fn paste(t: &mut Tab, text: &str) {
    t.write("#paste-text", text).await;
}

/// The panel in both colours, on a screen and on a phone.
async fn paste_everywhere(t: &mut Tab, name: &str) {
    for dark in [false, true] {
        let light = if dark { "dark" } else { "light" };
        t.dark(dark).await;
        t.picture(&format!("paste-{name}-{light}")).await;
        t.size(390, 844, true).await;
        t.fits(390).await;
        t.picture(&format!("phone-paste-{name}-{light}")).await;
        t.size(1280, 800, false).await;
    }
    t.dark(false).await;
}

/// Somebody pastes a text, sees what cannot be typed, stops it, and nothing of it stays.
#[tokio::test]
#[ignore = "needs a browser"]
async fn a_person_pastes_a_text() {
    let server = Server::start();
    let c = server.owner().await;
    let mut t = Tab::open(&server, &[]).await;
    t.dark(false).await;
    t.write("#login-name", "admin").await;
    t.write("#login-password", PASSWORD).await;
    t.click("#login button").await;
    t.sees("1280 \u{d7} 720").await;
    let open = "document.querySelector('#paste').matches(':popover-open')";
    let can = "!document.querySelector('#paste-type').disabled";
    t.open_paste().await;
    t.until(open).await;
    t.until("document.activeElement === document.querySelector('#paste-text')")
        .await;
    assert_eq!(t.js(can).await, false);

    // Every character of a US keyboard, and exactly these.
    let all: String = (' '..='~').chain(['\t', '\n']).collect();
    let same = "import('/source/layout.js').then(({ without }) => { const no = []; for (let i = 0; i < 0x3000; i++) if (without(String.fromCodePoint(i), 'us').size) no.push(i); return [0x3000 - no.length, without('a\u{201c}\u{1f600}\u{1f600}', 'us').get('\u{1f600}')]; })";
    assert_eq!(t.js(same).await, json!([97, 2]));
    paste(&mut t, &all).await;
    t.until(can).await;
    t.sees("97 characters").await;
    t.click("#paste-type").await;
    t.sees("97 characters typed.").await;
    let downs = || {
        let typed = server.typed();
        let keys = typed
            .iter()
            .filter(|l| l.starts_with("keyboard") && l.len() > 11);
        keys.cloned().collect::<Vec<_>>()
    };
    let first = downs();
    assert_eq!(first.len(), 97);
    assert_eq!(first[95..], ["keyboard 00 2b", "keyboard 00 28"]);
    assert_eq!(
        t.js("document.querySelector('#paste-text').value").await,
        ""
    );

    // Nothing is typed as long as something has no key, and nothing goes away by itself.
    paste(&mut t, "caf\u{e9} \u{e9}\u{20ac}\u{201c}\u{a0}\u{200b}ls\n").await;
    t.sees("Gluur cannot type these characters").await;
    assert_eq!(
        t.js("[...document.querySelectorAll('#paste-signs li')].map((e) => e.textContent)")
            .await,
        json!(["\u{e9} 2 times", "\u{20ac}", "\u{201c}", "U+00A0", "U+200B"])
    );
    assert_eq!(t.js(can).await, false);
    t.js("document.querySelector('#paste-form').requestSubmit()")
        .await;
    paste_everywhere(&mut t, "wrong").await;
    t.click("#paste-remove").await;
    assert_eq!(
        t.js("document.querySelector('#paste-text').value").await,
        "caf ls\n"
    );
    t.until(&format!(
        "{can} && !document.querySelector('#paste-wrong').checkVisibility()"
    ))
    .await;
    common::a_moment().await;
    assert_eq!(downs().len(), 97);
    paste_everywhere(&mut t, "ready").await;
    t.js("document.querySelector('#paste-text').value = 'a'.repeat(10001); document.querySelector('#paste-text').dispatchEvent(new Event('input'))").await;
    t.sees("10,001 characters. Gluur can type 10,000 at a time.")
        .await;
    assert_eq!(t.js(can).await, false);

    // On another layout there is a key for them, and it is remembered. A Mac sends the accent as a character of its own.
    let choose = |id: &str| {
        format!(
            "{{ const s = document.querySelector('#paste-layout'); s.value = '{id}'; s.dispatchEvent(new Event('change')); }}"
        )
    };
    t.js("document.querySelector('#paste-text').value = ''")
        .await;
    paste(&mut t, "Zoe\u{308} e\u{301}\u{20ac}^\n").await;
    t.sees("Gluur cannot type these characters").await;
    t.js(&choose("be")).await;
    t.until(can).await;
    t.sees("8 characters").await;
    t.sees("On a Mac some characters are on other keys.").await;
    paste_everywhere(&mut t, "layout").await;
    t.click("#paste-type").await;
    t.sees("8 characters typed.").await;
    let keys = [
        "02 1a", "00 12", "02 2f", "00 08", "00 2c", "00 1f", "40 08", "00 2f", "00 2c", "00 28",
    ];
    assert_eq!(downs()[97..], keys.map(|k| format!("keyboard {k}")));
    assert_eq!(t.js("localStorage.getItem('gluur-layout')").await, "be");
    // Page and server have the same rule for what can be typed.
    let sizes = "Promise.all([import('/source/layout.js'), import('/source/layouts.js')]).then(([{ typable }, { LAYOUTS }]) => Object.keys(LAYOUTS).map((l) => [l, [...typable(l)].join('')]))";
    let sizes = t.js(sizes).await;
    assert_eq!(sizes.as_array().unwrap().len(), 8);
    for one in sizes.as_array().unwrap() {
        let (layout, all) = (one[0].as_str().unwrap(), one[1].as_str().unwrap());
        t.js(&choose(layout)).await;
        t.js("document.querySelector('#paste-text').value = ''")
            .await;
        paste(&mut t, all).await;
        t.until(can).await;
        t.click("#paste-type").await;
        t.sees(&format!("{} characters typed.", all.chars().count()))
            .await;
    }
    t.js(&choose("us")).await;
    let count = downs().len();
    common::a_moment().await;
    assert_eq!(downs().len(), count);

    // Stop, and the text is still there to go on with.
    let long = "document.querySelector('#paste-text').value = 'echo secret-word\\n'.repeat(400); document.querySelector('#paste-text').dispatchEvent(new Event('input'))";
    t.js(long).await;
    t.click("#paste-type").await;
    t.until("document.querySelector('#paste-bar').value > 0.02")
        .await;
    assert_eq!(
        t.js("document.activeElement === document.querySelector('#paste-stop') && document.querySelector('#paste-text').readOnly").await,
        true
    );
    paste_everywhere(&mut t, "typing").await;
    t.click("#paste-stop").await;
    t.sees("Stopped after about ").await;
    let count = downs().len();
    common::a_moment().await;
    assert_eq!(downs().len(), count);
    assert!(server.record().ends_with("release\n"));
    assert_eq!(
        t.js("document.querySelector('#paste-text').value.length")
            .await,
        6800
    );
    paste_everywhere(&mut t, "stopped").await;

    // Closing the panel stops it too, and the text is gone. The next one is not mistaken for it.
    t.click("#paste-type").await;
    t.until("document.querySelector('#paste-bar').value > 0")
        .await;
    t.js("{ const p = document.querySelector('#paste'); p.hidePopover(); p.showPopover(); const f = document.querySelector('#paste-text'); window.left = f.value; f.value = 'zz'; f.dispatchEvent(new Event('input')); document.querySelector('#paste-form').requestSubmit(); }").await;
    t.sees("2 characters typed.").await;
    assert_eq!(t.js("window.left").await, "");
    let end = downs();
    assert_eq!(end[end.len() - 2..], ["keyboard 00 1d", "keyboard 00 1d"]);
    let secret = "document.documentElement.outerHTML.includes('secret-word') || JSON.stringify([{ ...localStorage }, { ...sessionStorage }]).includes('secret-word')";
    assert_eq!(t.js(secret).await, false);

    // A key of the person goes to the computer only when the panel is closed, by Esc or a click beside it.
    t.js(long).await;
    t.click("#paste-type").await;
    t.until("document.querySelector('#paste-bar').value > 0")
        .await;
    t.key("keyDown", "Escape", "Escape", 0).await;
    t.key("keyUp", "Escape", "Escape", 0).await;
    t.until(&format!(
        "!{open} && document.activeElement === document.querySelector('#stage')"
    ))
    .await;
    let count = downs().len();
    common::a_moment().await;
    assert_eq!(downs().len(), count);

    // Back to the other keys stops it as well.
    t.open_paste().await;
    t.js(long).await;
    t.click("#paste-type").await;
    t.until("document.querySelector('#paste-bar').value > 0")
        .await;
    t.click("#paste-back").await;
    t.until(&format!("!{open} && document.querySelector('#keys').matches(':popover-open') && document.activeElement === document.querySelector('#paste-open') && document.querySelector('#paste-text').value === ''")).await;
    common::a_moment().await;
    let count = downs().len();
    common::a_moment().await;
    assert_eq!(downs().len(), count);
    assert_eq!(t.js("document.activeElement.id").await, "paste-open");
    t.key("keyDown", "Escape", "Escape", 0).await;
    t.key("keyUp", "Escape", "Escape", 0).await;
    t.until("!document.querySelector('#keys').matches(':popover-open') && document.activeElement === document.querySelector('#stage')")
        .await;

    // Somebody else takes control in the middle.
    t.open_paste().await;
    t.js(long).await;
    t.click("#paste-type").await;
    t.until("document.querySelector('#paste-bar').value > 0")
        .await;
    let mut page = c.page().await;
    common::ask(&mut page, json!({ "type": "control" })).await;
    t.sees("because this page does not control the computer now")
        .await;
    assert_eq!(t.js(can).await, false);
    common::ask(&mut page, json!({ "type": "control" })).await;
    t.click("#take-control").await;
    t.until("!document.querySelector('#keys-open').disabled")
        .await;

    // The connection goes away.
    t.open_paste().await;
    t.js(long).await;
    t.click("#paste-type").await;
    t.until("document.querySelector('#paste-bar').value > 0")
        .await;
    common::signal(&server, "web", rustix::process::Signal::KILL);
    t.sees("because the connection was lost").await;
    let log = server.output.text();
    assert!(log.contains("types a pasted text") && !log.contains("secret-word"));

    t.no_errors(&["ERR_", "WebSocket", "401"]);
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn the_page_shows_only_the_buttons_that_are_connected() {
    for (option, there) in [
        ("--power-button", [true, true, false]),
        ("--reset-button", [false, false, true]),
    ] {
        let server = Server::with(&[option, "23"]);
        let mut t = Tab::open(&server, &[]).await;
        t.setup().await;
        t.click("#power-open").await;
        t.sees("Gluur cannot see whether the computer is on.").await;
        for (id, there) in ["power-short", "power-long", "power-reset"]
            .into_iter()
            .zip(there)
        {
            t.until(&format!(
                "document.querySelector('#{id}').checkVisibility() === {there}"
            ))
            .await;
        }
        t.no_errors(&[]);
    }
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn a_person_switches_the_supply() {
    let is = |text: &str| {
        format!(
            "document.querySelector('#supply-state').innerText === {}",
            json!(text)
        )
    };
    let server = Server::start();
    let mut t = Tab::open(&server, &[]).await;
    t.setup().await;
    t.click("#power-open").await;
    t.until("!document.querySelector('#supply').checkVisibility()")
        .await;
    t.picture("power-tiles").await;
    server.supply("10");
    t.until(&is("On")).await;
    t.sees("12.03 V \u{b7} 0.50 A \u{b7} 6.0 W").await;
    // Both tiles are equally large, and the whole second one opens the list.
    t.until("(([a, b, list]) => a.width === b.width && a.height === b.height && list.width > b.width - 3 && list.height > b.height - 3) \
         (['supply-off', 'supply-after-part', 'supply-after'].map(id => document.querySelector(`#${id}`).getBoundingClientRect()))")
        .await;
    t.picture("supply").await;
    t.click("#supply-off").await;
    t.sees("Cut the power? Unsaved work is lost.").await;
    t.picture("supply-confirm").await;
    t.click("#supply-no").await;
    t.until("document.querySelector('#supply-off').checkVisibility()")
        .await;
    t.until(&is("On")).await;
    t.click("#supply-off").await;
    t.click("#supply-yes").await;
    t.until(&is("Off")).await;
    t.js("(s => { s.value = 'same'; s.dispatchEvent(new Event('change')); })(document.querySelector('#supply-after'))").await;
    let file = server.dir.0.join("sim/sim-supply");
    eventually("the choice", || {
        (std::fs::read_to_string(&file).unwrap() == "02").then_some(())
    });
    t.until("document.querySelector('#supply-after-now').innerText === 'As before'")
        .await;
    t.picture("supply-off").await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    // Nothing to confirm this time.
    t.click("#supply-on").await;
    t.until(&is("On")).await;
    // Each action has an icon, and the color says what it does.
    t.until("['supply-on', 'supply-off', 'power-short', 'power-reset', 'power-long'].map(id => \
         document.querySelector(`#${id} svg`).getAttribute('class')).join(' ') === 'go cut warn warn cut'")
        .await;
    t.dark(true).await;
    t.picture("supply-dark").await;
    t.size(360, 740, true).await;
    t.fits(360).await;
    t.picture("phone-supply-dark").await;
    t.size(1280, 800, false).await;
    t.dark(false).await;
    server.supply("?2");
    t.until(&is("Power: unknown")).await;
    t.sees("The meter of the board does not answer.").await;
    t.until("['on', 'off'].every(n => document.querySelector(`#supply-${n}`).checkVisibility())")
        .await;
    t.picture("supply-blind").await;
    t.no_errors(&[]);
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn a_person_uses_the_power_buttons_and_gives_up_control() {
    let server = Server::start();
    let mut t = Tab::open(&server, &[]).await;
    t.setup().await;
    t.click("#power-open").await;
    t.sees("Computer on").await;
    t.picture("power").await;
    t.click("#power-long").await;
    t.sees("Hold the power button? This cuts the power, and unsaved work is lost.")
        .await;
    t.picture("power-confirm").await;
    t.click("#power-no").await;
    t.until("document.querySelector('#power-short').title === 'Asks the computer to shut down.'")
        .await;
    t.click("#power-short").await;
    t.click("#power-yes").await;
    t.sees("Turn it on or wake it").await;
    t.sees("Computer off").await;
    // Orange while it could end somebody's work, green when it only turns the computer on.
    t.until("document.querySelector('#power-short svg').getAttribute('class') === 'go'")
        .await;
    t.until("!document.querySelector('#power-short').disabled")
        .await;
    // Nothing to confirm this time.
    t.click("#power-short").await;
    t.sees("Computer on").await;
    t.sees("1280 \u{d7} 720").await;
    let short = ["power down", "power up"];
    eventually("two presses", || {
        (server.power()[2..] == [short, short].concat()).then_some(())
    });
    t.js("document.querySelector('#power').hidePopover()").await;

    // Another browser takes control while a key is down.
    t.click("#stage").await;
    t.key("rawKeyDown", "KeyA", "a", 0).await;
    recorded(&server, "keyboard 00 04");
    let mut other = server.client();
    assert_eq!(other.login(PASSWORD).await.0, hyper::StatusCode::OK);
    let mut page = other.page().await;
    page.send(Message::text(r#"{"type":"control"}"#))
        .await
        .unwrap();
    t.sees("You control the computer in another browser.").await;
    t.picture("watching").await;
    t.until("document.querySelector('#power-open').disabled && document.querySelector('#keys-open').disabled")
        .await;
    eventually("the key is released", || {
        server.record().ends_with("release\n").then_some(())
    });
    let typed = server.typed();
    t.key("keyUp", "KeyA", "a", 0).await;
    t.key("rawKeyDown", "KeyB", "b", 0).await;
    t.key("keyUp", "KeyB", "b", 0).await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(server.typed(), typed);

    t.click("#take-control").await;
    t.until("!document.querySelector('#watching').checkVisibility()")
        .await;
    t.key("rawKeyDown", "KeyC", "c", 0).await;
    t.key("keyUp", "KeyC", "c", 0).await;
    recorded(&server, "keyboard 00 06");
    t.no_errors(&[]);
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn a_captured_mouse_tells_how_far_it_moved() {
    let server = Server::start();
    let mut t = Tab::open(&server, &[]).await;
    t.setup().await;
    t.click("#keys-open").await;
    t.sees("Capture mouse").await;
    t.picture("keys").await;
    t.click("#capture").await;
    t.until("document.pointerLockElement === document.querySelector('#stage')")
        .await;
    // The browser reports the mouse again and again although it lies still. The attached computer must not hear of that.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let before = server.record();
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(server.record(), before, "nobody moved the mouse");
    // Those many reports of this browser also hold up a simulated mouse, for up to 20 s on a busy machine. So the page gets the movement directly.
    // It does not fit into one step of the mouse.
    t.js("{ const e = { movementX: 640, movementY: 400, buttons: 1, pointerType: 'mouse', bubbles: true }; document.querySelector('#stage').dispatchEvent(new PointerEvent('pointermove', e)); }").await;
    let steps = [
        (127, 127),
        (127, 127),
        (127, 127),
        (127, 19),
        (127, 0),
        (5, 0),
    ];
    let wanted = steps.map(|(x, y)| format!("move 01 {x} {y} 0"));
    eventually("the mouse moves", || {
        let got = lines(&server.dir.0.join("sim/sim-input.log"));
        got.windows(6).any(|w| w == wanted).then_some(())
    });
    t.js("document.exitPointerLock()").await;
    t.until("document.pointerLockElement === null").await;
    t.click("#stage").await;
    eventually("it shows places again", || {
        let last = server.record();
        last.lines().last()?.starts_with("mouse").then_some(())
    });
    t.js("{ const e = document.querySelector('#usb'); e.textContent = 'The computer does not see the keyboard and mouse. It is off, or the USB cable is not connected.'; e.hidden = false; }").await;
    t.picture("usb").await;
    t.no_errors(&[]);
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn a_missing_picture_is_explained() {
    let server = Server::start();
    let mut t = Tab::open(&server, &[]).await;
    t.setup().await;
    server.screen("stuck");
    t.sees("sends a signal, but no picture arrives").await;
    t.picture("no-picture").await;
    server.screen("hangs");
    t.sees("The video hardware of the device does not answer")
        .await;
    t.picture("stuck").await;
    server.screen("");
    t.sees("1280 \u{d7} 720").await;
    t.no_errors(&[]);
}

/// The computer changes its size: the picture follows with its own shape, and the mouse hits the same place.
#[tokio::test]
#[ignore = "needs Chromium"]
async fn the_page_follows_the_size_of_the_screen() {
    for (element, side, args) in [
        ("video", ["videoWidth", "videoHeight"], &[][..]),
        (
            "canvas",
            ["width", "height"],
            &["--force-webrtc-ip-handling-policy=disable_non_proxied_udp"][..],
        ),
    ] {
        let server = Server::start();
        let mut t = Tab::open(&server, args).await;
        t.setup().await;
        let mut sizes = gluur_core::sizes::COMMON.to_vec();
        sizes.push(gluur_core::sizes::Size::new(1280, 720));
        for s in sizes {
            server.size(&format!("{s} {s}"));
            let (w, h) = (s.width, s.height);
            t.until(&format!(
                "(() => {{ const e = document.querySelector('{element}'); return e.{} === {w} && e.{} === {h}; }})()",
                side[0], side[1]
            ))
            .await;
            t.sees(&format!("{w} \u{d7} {h}")).await;
            // Not stretched: the element keeps the shape of the picture.
            let fit = format!("getComputedStyle(document.querySelector('{element}')).objectFit");
            assert_eq!(t.js(&fit).await, "contain");
            // The place in the upper left of the picture, without the bars at the sides.
            let at = t
                .js(&format!(
                    "(() => {{ const r = document.querySelector('#stage').getBoundingClientRect(), k = Math.min(r.width / {w}, r.height / {h});
                    return [r.left + (r.width - {w} * k) / 2 + {w} * k / 4, r.top + (r.height - {h} * k) / 2 + {h} * k / 4]; }})()"
                ))
                .await;
            t.mouse("mouseMoved", &at, 0).await;
            eventually("the mouse arrives", || {
                let record = server.record();
                let last = record.lines().rfind(|l| l.starts_with("mouse"))?;
                let v: Vec<i32> = last
                    .split(' ')
                    .skip(2)
                    .take(2)
                    .map(|n| n.parse().unwrap())
                    .collect();
                let near = |v: i32| (v - 8192).abs() < 60;
                (near(v[0]) && near(v[1])).then_some(())
            });
            if [640, 1280, 1440].contains(&w) {
                t.picture(&format!("size-{element}-{s}")).await;
            }
        }
        server.size("1366x768 1366x768");
        t.sees("This screen size does not work yet").await;
        t.sees("1366 \u{d7} 768").await;
        t.picture(&format!("size-wrong-{element}")).await;
        server.size("1280x720 1280x720");
        t.sees("1280 \u{d7} 720").await;
        t.no_errors(&[]);
    }
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn the_eyes_say_why_there_is_no_picture() {
    let server = Server::start();
    let mut t = Tab::open(&server, &[]).await;
    t.setup().await;
    t.sees("1280 \u{d7} 720").await;
    // What the card said since then, also when it was there only for a moment.
    t.js("window.cards = []; new MutationObserver(() => { const e = document.querySelector('#peek'); cards.push(e.hidden ? '' : e.innerText); }).observe(document.querySelector('#peek'), { attributes: true, childList: true, subtree: true, characterData: true })").await;

    // A computer that changes its screen has no signal for a moment.
    server.computer("off");
    tokio::time::sleep(Duration::from_millis(1200)).await;
    server.computer("on ");
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert_eq!(
        t.js("cards.filter(Boolean).length").await,
        0,
        "a short gap must not show"
    );

    server.computer("off");
    let asleep = "document.querySelector('#peek').checkVisibility() && document.querySelector('#peek').matches('.peek--asleep') && document.querySelector('#notice').hidden";
    t.until(asleep).await;
    for text in [
        "No signal",
        "The computer sends no picture",
        "check the HDMI cable",
    ] {
        t.sees(text).await;
    }
    t.picture("eyes-asleep").await;

    // Mouse and keyboard still work, and the eyes look at the mouse. There is no picture, so the whole place is the screen.
    let at = "(() => { const r = document.querySelector('#stage').getBoundingClientRect(); return [r.left + r.width / 4, r.top + r.height / 4]; })()";
    let at = t.js(at).await;
    t.click("#stage").await;
    t.mouse("mouseMoved", &at, 0).await;
    eventually("the mouse arrives", || {
        let record = server.record();
        let last = record.lines().rfind(|l| l.starts_with("mouse"))?;
        let v: Vec<i32> = (last.split(' ').skip(2).take(2))
            .map(|n| n.parse().unwrap())
            .collect();
        v.iter().all(|v| (v - 8192).abs() < 60).then_some(())
    });
    t.key("rawKeyDown", "KeyA", "a", 0).await;
    recorded(&server, "keyboard 00 04");
    t.key("keyUp", "KeyA", "a", 0).await;
    let look = "document.querySelector('.peek__pupils').style.getPropertyValue('--to-x')";
    t.until(&format!(
        "document.querySelector('#peek').matches('.peek--follow') && {look} < 0"
    ))
    .await;
    t.picture("eyes-awake").await;

    // From one card to the other without anything in between.
    t.js("cards.length = 0").await;
    server.size("1366x768 1366x768");
    server.computer("on ");
    t.sees("This screen size does not work yet").await;
    t.sees("1366 \u{d7} 768").await;
    t.sees("Set the computer to 1920 \u{d7} 1080.").await;
    assert_eq!(
        t.js("cards.includes('')").await,
        false,
        "the card must not flicker"
    );
    assert_eq!(
        t.js("document.querySelector('#peek').matches('.peek--asleep')")
            .await,
        false
    );
    t.picture("eyes-size").await;
    assert_eq!(
        t.js("document.elementFromPoint(640, 400).closest('#peek')")
            .await,
        Value::Null,
        "the card takes no clicks"
    );

    server.size("1920x1080 1920x1080 120");
    t.sees("This refresh rate does not work yet").await;
    t.sees("1920 \u{d7} 1080, 120 Hz").await;
    t.picture("eyes-rate").await;

    // Nobody knows the size.
    server.size("1366x768");
    t.sees("This video signal does not work yet").await;
    assert_eq!(
        t.js("document.querySelector('.peek__size').hidden").await,
        true
    );
    t.picture("eyes-unknown").await;

    server.size("1280x720 1280x720");
    t.sees("1280 \u{d7} 720").await;
    t.until("document.querySelector('#peek').hidden && !document.querySelector('#peek').matches('.peek--follow')").await;
    t.no_errors(&[]);
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn a_person_uploads_an_image_and_puts_it_into_the_drive() {
    let server = Server::start();
    let mut t = Tab::open(&server, &[]).await;
    t.setup().await;
    t.dark(false).await;
    t.click("#drive-open").await;
    t.sees("The drive is empty.").await;
    let files = Dir::new();
    let path = files.0.join("my disk.img");
    std::fs::write(&path, vec![7; 9_000_000]).unwrap();
    t.choose("#image-file", &path).await;
    t.sees("9.0 MB").await;
    t.until("document.querySelector('#upload').hidden && !document.querySelector('#image-choose').disabled")
        .await;
    t.click("#images button").await;
    t.sees("The computer sees my disk.img as a USB disk.").await;
    t.picture("drive").await;
    assert_eq!(server.drive(), ["insert disk 9000000 my disk.img"]);

    // An .iso can be both.
    let iso = files.0.join("install.iso");
    let mut data = vec![7; 700_000];
    data[16 * 2048 + 1..][..5].copy_from_slice(b"CD001");
    data[16 * 2048 + 40..][..32].copy_from_slice(format!("{:32}", "INSTALL").as_bytes());
    std::fs::write(&iso, data).unwrap();
    t.choose("#image-file", &iso).await;
    t.sees("As CD").await;
    t.picture("drive-iso").await;
    t.click("button[aria-label='As CD install.iso']").await;
    t.sees("The computer sees install.iso as a CD.").await;
    t.click("#images button").await;
    t.sees("The computer sees my disk.img as a USB disk.").await;
    t.click("button[aria-label='As disk install.iso']").await;
    t.sees("The computer sees install.iso as a USB disk.").await;
    t.click("#images button").await;
    t.sees("The computer sees my disk.img as a USB disk.").await;
    let last = [
        "insert cd 700000 INSTALL",
        "eject",
        "insert disk 9000000 my disk.img",
        "eject",
        "insert disk 700000 install.iso",
    ];
    assert_eq!(server.drive()[2..7], last);
    t.click("button[aria-label='Delete install.iso']").await;
    t.sees("Really delete").await;
    t.click("button[aria-label='Really delete install.iso']")
        .await;
    t.until("document.querySelector('#images').children.length === 1")
        .await;

    let bad = files.0.join("notes.txt");
    std::fs::write(&bad, "x").unwrap();
    t.choose("#image-file", &bad).await;
    t.sees("This name cannot be used.").await;
    t.size(360, 740, true).await;
    t.dark(true).await;
    t.fits(360).await;
    t.picture("phone-drive-dark").await;
    t.size(1280, 800, false).await;

    // The computer has locked the drive.
    let locked = server.dir.0.join("sim/locked");
    std::fs::write(&locked, "").unwrap();
    t.click("#drive-eject").await;
    t.sees("Eject it on the computer, or force it here.").await;
    t.picture("drive-locked").await;
    t.click("#drive-force").await;
    t.sees("a program that reads the disk now can fail").await;
    t.sees("The computer sees my disk.img as a USB disk.").await;
    t.click("#drive-force").await;
    t.sees("The drive is empty.").await;
    std::fs::remove_file(locked).unwrap();
    let delete = "#images button:last-child";
    t.click(delete).await;
    t.sees("Really delete").await;
    assert!(server.dir.0.join("web/images/my disk.img").exists());
    t.click(delete).await;
    t.until("document.querySelector('#images').children.length === 0")
        .await;
    assert!(!server.dir.0.join("web/images/my disk.img").exists());
    t.no_errors(&["422 (Unprocessable"]);
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn a_person_uses_a_certificate_and_a_passkey() {
    let server = Server::start();
    let mut t = Tab::empty(&[]).await;
    t.dark(false).await;
    t.call("WebAuthn.enable", json!({})).await;
    let phone = json!({ "options": {
        "protocol": "ctap2", "transport": "internal", "hasResidentKey": true, "hasUserVerification": true,
        "isUserVerified": true, "automaticPresenceSimulation": true,
    }});
    let phone = t.call("WebAuthn.addVirtualAuthenticator", phone).await["authenticatorId"].clone();

    // With a number instead of a name there are no passkeys, and the page says why.
    t.go(&server.address.to_string()).await;
    t.setup().await;
    t.settings("account").await;
    t.sees("You opened this page with a number.").await;
    t.until("!document.querySelector('#passkey-new').checkVisibility()")
        .await;

    // A certificate from the owner. Here nobody made it, but the files are the same.
    let (cert, key) = certificate("localhost");
    let folder = Dir::new();
    let (cert_file, key_file) = (folder.0.join("fullchain.pem"), folder.0.join("privkey.pem"));
    std::fs::write(&cert_file, cert).unwrap();
    std::fs::write(&key_file, key).unwrap();
    t.settings("device").await;
    t.sees("so browsers show a warning").await;
    t.sees("Made by this device").await;
    t.sees("Gluur").await;
    t.sees("Jan 1, 2025 to Dec 31, 2049").await;
    t.js("document.querySelector('#certificate-new').scrollIntoView()")
        .await;
    t.picture("certificate-light").await;
    t.click("#certificate-new").await;
    t.choose("#certificate-files", &cert_file).await;
    t.write("#certificate-password", PASSWORD).await;
    t.click("#certificate button").await;
    t.sees("Choose the certificate and its key").await;
    t.choose_all("#certificate-files", &[&cert_file, &key_file])
        .await;
    t.js("window.before = true").await;
    t.click("#certificate button").await;
    server
        .output
        .wait("web: \"admin\" sets a new certificate, SHA-256 ");
    // The page loads itself again, and opens the same page of the settings.
    t.until(
        "window.before === undefined && document.querySelector('#page-device')?.checkVisibility()",
    )
    .await;
    t.sees("1280 \u{d7} 720").await;

    let host = format!("localhost:{}", server.address.port());
    t.go(&host).await;
    t.sees("Log in").await;
    t.until("!document.querySelector('#passkey-login').checkVisibility()")
        .await;
    t.write("#login-password", PASSWORD).await;
    t.click("#login button").await;
    t.sees("1280 \u{d7} 720").await;
    t.settings("device").await;
    t.sees("Your own certificate").await;
    t.sees("rcgen self signed cert").await;
    assert_eq!(
        t.js("document.querySelector('#certificate-names').textContent")
            .await,
        "localhost"
    );
    t.click("#certificate-remove").await;
    t.sees("browsers show a warning again").await;
    t.js("document.querySelector('#certificate-reset').scrollIntoView({ block: 'end' })")
        .await;
    t.picture("certificate-delete-light").await;
    t.write("#certificate-reset-password", "not my password")
        .await;
    t.click("#certificate-reset button.danger").await;
    t.sees("The password is not right.").await;
    t.click("#certificate-reset-cancel").await;
    t.until("!document.querySelector('#certificate-reset').checkVisibility()")
        .await;
    t.settings("account").await;
    t.click("#passkey-new").await;
    t.write("#passkey-name", "My phone").await;
    t.write("#passkey-password", "not my password").await;
    t.click("#passkey button").await;
    t.sees("The password is not right.").await;
    t.js("document.querySelector('#passkey-password').value = ''")
        .await;
    t.write("#passkey-password", PASSWORD).await;
    t.click("#passkey button").await;
    t.sees("for localhost").await;
    t.js("document.querySelector('#passkeys').scrollIntoView()")
        .await;
    t.picture("passkeys-light").await;

    // The same phone does not make a second one.
    t.click("#passkey-new").await;
    t.write("#passkey-name", "Again").await;
    t.write("#passkey-password", PASSWORD).await;
    t.click("#passkey button").await;
    t.sees("There is already a passkey for this device.").await;

    t.click("#logout").await;
    t.sees("Log in with a passkey").await;
    t.picture("login-passkey-light").await;
    t.click("#passkey-login").await;
    t.sees("1280 \u{d7} 720").await;
    server
        .output
        .wait("web: \"admin\" logs in with a passkey from ");
    // It is also there for a new visit.
    t.js("fetch('/api/logout', { method: 'POST' }).then(() => {})")
        .await;
    t.go(&host).await;
    t.click("#passkey-login").await;
    t.sees("1280 \u{d7} 720").await;

    // Without a finger, a face or a PIN there is no login.
    t.settings("account").await;
    t.click("#logout").await;
    let p = json!({ "authenticatorId": phone, "isUserVerified": false });
    t.call("WebAuthn.setUserVerified", p).await;
    t.click("#passkey-login").await;
    t.sees("You were not logged in.").await;
    let p = json!({ "authenticatorId": phone, "isUserVerified": true });
    t.call("WebAuthn.setUserVerified", p).await;
    t.click("#passkey-login").await;
    t.sees("1280 \u{d7} 720").await;

    // The page asks first. Removing it ends the session that it opened.
    t.settings("account").await;
    t.click("#passkeys button").await;
    t.sees("Delete the passkey \u{201c}My phone\u{201d}?").await;
    t.picture("passkey-delete-light").await;
    t.click("#passkey-gone-cancel").await;
    t.until("!document.querySelector('#passkey-gone').checkVisibility()")
        .await;
    t.sees("for localhost").await;
    t.click("#passkeys button").await;
    t.click("#passkey-gone button.danger").await;
    t.until("document.querySelector('#login').checkVisibility()")
        .await;

    // Back to the certificate of the device.
    t.write("#login-password", PASSWORD).await;
    t.click("#login button").await;
    t.sees("1280 \u{d7} 720").await;
    t.settings("device").await;
    t.click("#certificate-remove").await;
    t.write("#certificate-reset-password", PASSWORD).await;
    t.js("window.before = true").await;
    t.click("#certificate-reset button.danger").await;
    server
        .output
        .wait("web: \"admin\" goes back to the certificate that this device made");
    // The page loads itself again.
    t.until(
        "window.before === undefined && document.querySelector('#page-device')?.checkVisibility()",
    )
    .await;
    t.settings("device").await;
    t.sees("Made by this device").await;
    t.no_errors(&[
        "403 (Forbidden)",
        "422 (Unprocessable",
        "401 (Unauthorized)",
    ]);
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn a_board_without_power_control_does_not_speak_of_it() {
    let server = Server::with(&["--board", "sim-lite"]);
    let mut t = Tab::open(&server, &[]).await;
    t.dark(false).await;
    t.setup().await;
    t.sees("Disk").await;
    let silent = "!/power|reset/i.test(document.body.innerText)";
    t.until(silent).await;
    t.picture("lite").await;
    t.settings("users").await;
    t.sees("Administrator").await;
    t.until(silent).await;
    t.click("#user-add").await;
    t.sees("Use the computer: keyboard, mouse and virtual drive")
        .await;
    t.write("#user-name", "Anna").await;
    t.click("label:has(#set-operator)").await;
    t.click("label:has(#set-custom)").await;
    t.sees("Insert and eject images").await;
    t.until(silent).await;
    t.picture("lite-user").await;
    t.click("label:has(#set-admin)").await;
    t.write("#user-secret", "password of Anna").await;
    t.write("#user-password", PASSWORD).await;
    t.click("#user button.main").await;
    t.until("document.querySelectorAll('#users-list li').length === 2")
        .await;
    t.until("[...document.querySelectorAll('#users-list li')].every(l => l.textContent.includes('Administrator'))").await;
    t.no_errors(&[]);
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn a_person_chooses_who_sets_the_clock() {
    let good = "state synced\nchecked 1798400000\nserver 192.0.2.7\n";
    let d = Device::prepared(|dir| std::fs::write(dir.join("gluur-time"), good).unwrap());
    let mut t = Tab::open(&d.server, &[]).await;
    t.dark(false).await;
    t.setup().await;
    t.settings("time").await;
    t.sees("In step with the time servers. Last checked on")
        .await;
    t.until("document.querySelector('#time-servers').value === 'pool.ntp.org' && document.querySelector('#time-automatic').checked && !document.querySelector('#time-apart').textContent").await;
    t.picture("time-light").await;
    t.size(360, 740, true).await;
    t.fits(360).await;
    t.picture("phone-time-light").await;
    t.size(1280, 800, false).await;
    let empty = "document.querySelector('#time-servers').value = ''";
    t.js(empty).await;
    t.write("#time-servers", "not good").await;
    t.click("#time-save").await;
    // Two names in one line are two servers.
    t.sees("Saved.").await;
    assert_eq!(
        d.read("system/time").as_deref(),
        Some("ntp on\nserver not\nserver good\n")
    );
    t.js(empty).await;
    t.write("#time-servers", "-x").await;
    t.click("#time-save").await;
    t.sees("Use at most 4 names or addresses").await;
    t.js(empty).await;
    t.write("#time-servers", "ntp.example.org 192.0.2.1").await;
    t.click("#time-save").await;
    t.sees("Saved.").await;
    t.picture("time-servers").await;
    t.size(360, 740, true).await;
    t.fits(360).await;
    t.picture("phone-time-servers").await;
    t.size(1280, 800, false).await;
    t.until("document.querySelector('#time-dhcp').checked")
        .await;
    t.click("#time-dhcp").await;
    t.click("#time-save").await;
    t.sees("Saved.").await;
    assert_eq!(d.read("system/time-dhcp").as_deref(), Some("off\n"));
    t.click("#time-dhcp").await;
    std::fs::write(
        d.path("gluur-time"),
        "state synced\nchecked 1798400000\nserver browser\n",
    )
    .unwrap();
    t.sees("The time is from your browser, set on").await;
    t.click("#time-default").await;
    t.click("#time-automatic").await;
    t.click("#time-save").await;
    t.sees("Saved.").await;
    assert_eq!(d.read("system/time").as_deref(), Some("ntp off\n"));

    // The clock of this computer is an hour behind, and the system says that nothing sets the one of the device.
    std::fs::write(d.path("gluur-time"), "state off\n").unwrap();
    t.js("const now = Date.now; Date.now = () => now() - 3700000")
        .await;
    t.sees("The clock of the device is 1 hour ahead of the one of this computer.")
        .await;
    t.sees("Nothing sets the clock.").await;
    t.picture("time-wrong").await;
    t.size(360, 740, true).await;
    t.fits(360).await;
    t.picture("phone-time-wrong").await;
    t.size(1280, 800, false).await;
    // It cannot be changed where the system says nothing.
    std::fs::remove_file(d.path("gluur-time")).unwrap();
    t.sees("The system of the device sets the clock. It cannot be changed here.")
        .await;
    t.no_errors(&["422 (Unprocessable Entity)"]);
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn a_person_chooses_the_speed_of_the_usb_port() {
    let server = Server::start();
    let usb = server.dir.0.join("sim/usb");
    let mut t = Tab::open(&server, &[]).await;
    t.dark(false).await;
    t.setup().await;
    t.settings("device").await;
    t.until("document.querySelector('#usb-speed-automatic').checked")
        .await;
    t.sees("In use now: fast (480 Mbit/s).").await;
    t.sees("drop out for a moment").await;
    everywhere(&mut t, "#usb-speed", "usb-speed").await;
    t.click("#usb-speed-compatible").await;
    std::fs::write(usb.join("udc/sim/current_speed"), "full-speed\n").unwrap();
    // Only the button changes something.
    t.sees("In use now: slow (12 Mbit/s).").await;
    assert_eq!(
        std::fs::read_to_string(usb.join("max_speed")).unwrap(),
        "super-speed-plus"
    );
    t.until("document.querySelector('#usb-speed-compatible').checked")
        .await;
    t.click("#usb-speed-save").await;
    t.sees("Saved. Keyboard, mouse and virtual drive are back in a moment.")
        .await;
    assert_eq!(
        std::fs::read_to_string(usb.join("max_speed")).unwrap(),
        "full-speed"
    );
    // On another kernel there is one choice less.
    std::fs::remove_file(usb.join("auto_speed")).unwrap();
    t.click("#usb-speed-fast").await;
    t.click("#usb-speed-save").await;
    t.until("document.querySelector('#usb-speed-automatic-part').hidden && document.querySelector('#usb-speed-fast').checked")
        .await;
    t.no_errors(&[]);
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn a_person_opens_the_card_as_a_usb_drive() {
    let d =
        Device::prepared(|dir| std::fs::write(dir.join("gluur-usb-drive"), "minutes 5\n").unwrap());
    let mut t = Tab::open(&d.server, &[]).await;
    t.dark(false).await;
    t.setup().await;
    t.settings("device").await;
    t.until("document.querySelector('#usb-drive-minutes').value === '5'")
        .await;
    t.js("const s = document.querySelector('#usb-drive-minutes'); s.value = '15'; s.dispatchEvent(new Event('change'))").await;
    common::eventually("the time", || {
        d.read("system/usb-drive-minutes").filter(|m| m == "15\n")
    });
    t.click("#usb-drive summary").await;
    t.sees("so it can take over this device").await;
    everywhere(&mut t, "#usb-drive", "usb-drive").await;
    t.write("#usb-drive-password", "not my password").await;
    t.click("#usb-drive-form button.main").await;
    t.sees("The password is not right.").await;
    assert!(d.read("opened").is_none());
    t.js("document.querySelector('#usb-drive-password').value = ''")
        .await;
    t.write("#usb-drive-password", PASSWORD).await;
    t.click("#usb-drive-form button.main").await;
    t.sees("The device restarts as a USB drive").await;
    t.picture("usb-drive-restart-light").await;
    common::eventually("the wish", || d.read("opened"));
    t.no_errors(&["403 (Forbidden)"]);
}

/// The section of the settings, on a screen and on a phone, light and dark.
async fn everywhere(t: &mut Tab, selector: &str, name: &str) {
    let up = format!("document.querySelector('{selector}').scrollIntoView()");
    for dark in [false, true] {
        let light = if dark { "dark" } else { "light" };
        t.dark(dark).await;
        t.js(&up).await;
        t.picture(&format!("{name}-{light}")).await;
        t.size(390, 1200, true).await;
        t.fits(390).await;
        t.js(&up).await;
        t.picture(&format!("phone-{name}-{light}")).await;
        t.size(1280, 800, false).await;
    }
    t.dark(false).await;
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn a_person_gives_the_device_another_name() {
    let d = Device::prepared(|dir| {
        std::fs::write(dir.join("gluur-hostname"), "default gluur\n").unwrap()
    });
    let port = d.server.address.port();
    // As in a network that knows the names.
    let mut t = Tab::empty(&["--host-resolver-rules=MAP *.local 127.0.0.1"]).await;
    t.dark(false).await;
    t.call("WebAuthn.enable", json!({})).await;
    let phone = json!({ "options": {
        "protocol": "ctap2", "transport": "internal", "hasResidentKey": true, "hasUserVerification": true,
        "isUserVerified": true, "automaticPresenceSimulation": true,
    }});
    t.call("WebAuthn.addVirtualAuthenticator", phone).await;
    t.go(&format!("gluur.local:{port}")).await;
    t.setup().await;
    t.settings("account").await;
    t.click("#passkey-new").await;
    t.write("#passkey-name", "My phone").await;
    t.write("#passkey-password", PASSWORD).await;
    t.click("#passkey button").await;
    t.sees("for gluur.local").await;

    t.settings("device").await;
    let old = format!("https://gluur.local:{port}");
    t.sees(&format!(
        "This device is called gluur. Its address in your network is {old}."
    ))
    .await;
    everywhere(&mut t, "#hostname", "name").await;
    t.write("#hostname-name", "-x").await;
    t.sees("Use letters, digits and -").await;
    t.until("!document.querySelector('#hostname-change').checkVisibility()")
        .await;
    t.js("document.querySelector('#hostname-name').value = ''")
        .await;
    t.write("#hostname-name", "kvm-1").await;
    let new = format!("https://kvm-1.local:{port}");
    t.sees(&format!("The new address is {new}")).await;
    t.sees(&format!("{old} stops working.")).await;
    t.sees("So browsers warn once more").await;
    t.sees("Yours: \u{201c}My phone\u{201d} for gluur.local")
        .await;
    everywhere(&mut t, "#hostname", "name-new").await;
    t.write("#hostname-password", "not my password").await;
    t.click("#hostname-change button.main").await;
    t.sees("The password is not right.").await;
    // What somebody typed is still there.
    t.until("document.querySelector('#hostname-name').value === 'kvm-1'")
        .await;
    t.js("document.querySelector('#hostname-password').value = ''")
        .await;
    t.write("#hostname-password", PASSWORD).await;
    std::fs::write(d.path("taken"), "").unwrap();
    t.click("#hostname-change button.main").await;
    t.sees("Another device in the network already has the name kvm-1")
        .await;
    t.sees("The address of this page no longer works.").await;
    everywhere(&mut t, "#hostname", "name-done").await;
    // The page still works, and so does the way to the new one.
    t.js("window.before = true").await;
    t.click("#hostname-link").await;
    t.until(&format!(
        "window.before === undefined && location.href.startsWith('https://kvm-2.local:{port}/')"
    ))
    .await;
    t.sees("Log in").await;
    // The passkey belongs to the old name, so nobody is offered it here.
    t.until("!document.querySelector('#passkey-login').checkVisibility()")
        .await;
    t.write("#login-password", PASSWORD).await;
    t.click("#login button").await;
    t.sees("1280 \u{d7} 720").await;
    t.settings("device").await;
    t.sees("This device is called kvm-1. Its address in your network is")
        .await;
    t.sees("kvm-2.local").await;

    // As long as the system does not say it, there is no way to a device that could be another one.
    let no_way = "!document.querySelector('#hostname-link').checkVisibility() && !document.querySelector('#hostname-link').hasAttribute('href')";
    for (name, says) in [("desk-1", ""), ("desk-2", "other.local\n")] {
        std::fs::write(d.path("announce"), says).unwrap();
        t.js("document.querySelector('#hostname-name').select()")
            .await;
        t.call("Input.insertText", json!({ "text": name })).await;
        t.write("#hostname-password", PASSWORD).await;
        t.click("#hostname-change button.main").await;
        // The server waits first.
        tokio::time::sleep(Duration::from_secs(5)).await;
        if says.is_empty() {
            t.sees("Its address is not known yet").await;
            t.until(no_way).await;
            everywhere(&mut t, "#hostname", "name-unknown").await;
        } else {
            t.sees("The network does not know it as desk-2 yet").await;
            t.until(&format!(
                "document.querySelector('#hostname-link').href === 'https://other.local:{port}/'"
            ))
            .await;
        }
        t.sees("The address of this page may stop working.").await;
    }
    std::fs::remove_file(d.path("announce")).unwrap();

    // Back to the name of before, and the passkey works again.
    std::fs::remove_file(d.path("taken")).unwrap();
    t.js("document.querySelector('#hostname-name').select()")
        .await;
    t.call("Input.insertText", json!({ "text": "gluur" })).await;
    t.until("document.querySelector('#hostname-passkeys').hidden")
        .await;
    t.write("#hostname-password", PASSWORD).await;
    t.click("#hostname-change button.main").await;
    t.sees("The device has its new name.").await;
    t.click("#hostname-link").await;
    // The login of before still counts there.
    t.sees("1280 \u{d7} 720").await;
    t.settings("account").await;
    t.click("#logout").await;
    t.click("#passkey-login").await;
    t.sees("1280 \u{d7} 720").await;
    t.no_errors(&["403 (Forbidden)"]);
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn a_person_turns_ssh_on_and_off() {
    let d = Device::prepared(|dir| {
        let (cert, key) = certificate("localhost");
        std::fs::create_dir(dir.join("web")).unwrap();
        std::fs::write(dir.join("web/own-certificate.pem"), cert + &key).unwrap();
    });
    let mut t = Tab::empty(&[]).await;
    t.dark(false).await;
    t.call("WebAuthn.enable", json!({})).await;
    let phone = json!({ "options": {
        "protocol": "ctap2", "transport": "internal", "hasResidentKey": true, "hasUserVerification": true,
        "isUserVerified": true, "automaticPresenceSimulation": true,
    }});
    t.call("WebAuthn.addVirtualAuthenticator", phone).await;
    t.go(&format!("localhost:{}", d.server.address.port()))
        .await;
    t.setup().await;
    d.root_is(Some(PASSWORD));
    let top = "document.querySelector('#ssh').scrollIntoView()";

    t.settings("device").await;
    t.sees("SSH is off.").await;
    t.sees("The password of root is your password.").await;
    t.sees("SSH does not ask for a login code or a passkey")
        .await;
    t.until("!document.querySelector('#ssh-command').checkVisibility() && !document.querySelector('#ssh-passkey').checkVisibility()").await;
    t.unfold("#ssh-password").await;
    t.js(top).await;
    t.picture("ssh-off").await;
    t.write("#ssh-password", "not my password").await;
    t.click("#ssh-on button.main").await;
    t.sees("The password is not right.").await;
    t.js("document.querySelector('#ssh-password').value = ''")
        .await;
    t.write("#ssh-password", PASSWORD).await;
    t.click("#ssh-on button.main").await;
    t.sees("SSH is on.").await;
    t.sees("ssh root@localhost").await;
    assert_eq!(d.read("system/ssh").unwrap(), "on\n");
    let left = "document.querySelector('#ssh-password').value";
    t.until(&format!("{left} === ''")).await;
    t.js(top).await;
    t.picture("ssh-on").await;
    t.size(360, 740, true).await;
    t.dark(true).await;
    t.js(top).await;
    t.fits(360).await;
    t.picture("ssh-phone").await;
    t.size(1280, 800, false).await;
    t.dark(false).await;
    t.click("#ssh-off button").await;
    t.sees("SSH is off.").await;

    // Keys. A secret does not even leave the browser.
    let key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4f Zo\u{eb} <b>at</b> home";
    t.sees("There are no SSH keys on this device.").await;
    t.click("#ssh-key-new").await;
    let secret = ["-----BEGIN OPENSSH", "PRIVATE KEY-----"].join(" ");
    t.write("#ssh-key-text", &secret).await;
    t.write("#ssh-key-password", PASSWORD).await;
    t.click("#ssh-key button.main").await;
    t.sees("This is a private key. Keep it to yourself and add the file that ends in .pub.")
        .await;
    t.until("document.querySelector('#ssh-key-text').value === ''")
        .await;
    t.write("#ssh-key-text", &format!("no-pty {key}")).await;
    t.click("#ssh-key button.main").await;
    t.sees("Line 1: There is something in front of the key.")
        .await;
    t.js("document.querySelector('#ssh-key-text').value = ''")
        .await;
    let folder = Dir::new();
    let file = folder.0.join("id_ed25519.pub");
    std::fs::write(&file, format!("{key}\r\n")).unwrap();
    t.choose("#ssh-key-file", &file).await;
    t.write("#ssh-key-name", "Work <b>laptop</b>").await;
    t.js(top).await;
    t.picture("ssh-key-add").await;
    t.click("#ssh-key button.main").await;
    t.sees("The key was added.").await;
    t.sees("Work <b>laptop</b>").await;
    t.sees("Ed25519").await;
    t.sees("SSH is off.").await;
    t.js("document.querySelector('#ssh-keys').scrollIntoView()")
        .await;
    t.picture("ssh-keys").await;
    t.click("#ssh-key-new").await;
    t.write("#ssh-key-text", key).await;
    t.write("#ssh-key-password", PASSWORD).await;
    t.click("#ssh-key button.main").await;
    t.sees("Nothing was added. Already there: \u{201c}Work <b>laptop</b>\u{201d}.")
        .await;
    t.click("#ssh-list button").await;
    t.sees("A connection that is open now stays until it ends.")
        .await;
    t.picture("ssh-key-remove").await;
    t.write("#ssh-gone-password", PASSWORD).await;
    t.click("#ssh-key-gone button.danger").await;
    t.sees("The key was deleted.").await;
    t.until("!document.querySelector('#ssh-list').children.length")
        .await;

    // With a passkey instead of the password.
    t.settings("account").await;
    t.click("#passkey-new").await;
    t.write("#passkey-name", "My phone").await;
    t.write("#passkey-password", PASSWORD).await;
    t.click("#passkey button").await;
    t.sees("for localhost").await;
    t.js("location.reload()").await;
    t.until("document.querySelector('#status')?.textContent.startsWith('1280') === true")
        .await;
    t.settings("device").await;
    t.sees("SSH is off.").await;
    t.unfold("#ssh-password").await;
    t.click("#ssh-passkey").await;
    t.sees("SSH is on.").await;

    // The system does not do it.
    d.mode("fail");
    t.click("#ssh-off button").await;
    t.sees("The device did not confirm that SSH is off.").await;
    t.sees("SSH should be off, but the device did not confirm that. It may still be on.")
        .await;
    d.mode("");
    t.click("#ssh-off button").await;
    t.sees("SSH is off.").await;

    // The first administrator is gone, and another one takes the place.
    let mut c = d.server.client();
    assert_eq!(c.login(PASSWORD).await.0, 200);
    let me = c.call("GET", "/api/state", None).await.1["user"]["id"].clone();
    let all = gluur_web::Rights::NAMES.map(|(_, n)| n);
    let mut anna = common::user(&mut c, "Anna", &all).await;
    common::user(&mut c, "Ben", &["watch", "settings", "users"]).await;
    let path = format!("/api/users/{}", me.as_str().unwrap());
    let body = json!({ "password": PASSWORD });
    assert_eq!(anna.call("DELETE", &path, Some(body)).await.0, 200);
    d.root_is(None);
    for (name, sees) in [("Ben", false), ("Anna", true)] {
        t.until("document.querySelector('#login').checkVisibility()")
            .await;
        t.js("document.querySelector('#login-name').value = ''")
            .await;
        t.write("#login-name", name).await;
        t.write("#login-password", PASSWORD).await;
        t.click("#login button").await;
        t.sees("1280 \u{d7} 720").await;
        t.settings("account").await;
        t.sees(&format!("You are {name}.")).await;
        t.settings("device").await;
        if !sees {
            t.until("document.querySelector('#ssh').hidden").await;
            t.click("#logout").await;
        }
    }
    t.sees("Root has no password, because the first administrator was deleted")
        .await;
    t.unfold("#ssh-take-password").await;
    t.js(top).await;
    t.picture("ssh-free").await;
    t.write("#ssh-take-password", PASSWORD).await;
    t.click("#ssh-take button").await;
    t.sees("The password of root is your password.").await;
    d.root_is(Some(PASSWORD));
    t.no_errors(&[
        "403 (Forbidden)",
        "401 (Unauthorized)",
        "422 (Unprocessable",
        "502 (Bad Gateway)",
    ]);
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn the_memory_card_of_a_device_with_its_own_storage() {
    const ID: &str = "035344534433324780b1c2d3e4014a00";
    let card =
        |slot: &str, more: &str| format!("on=device\ncard={slot}\nid={ID}\nsize=30436\n{more}");
    let d = Device::prepared(|dir| {
        std::fs::write(
            dir.join("gluur-data"),
            card("other", "contents=vfat HOLIDAY\n"),
        )
        .unwrap();
    });
    let says = |text: String| {
        std::fs::write(d.path("gluur-data.new"), text).unwrap();
        std::fs::rename(d.path("gluur-data.new"), d.path("gluur-data")).unwrap();
    };
    let mut t = Tab::open(&d.server, &[]).await;
    t.dark(false).await;
    t.setup().await;
    t.click("#drive-open").await;
    t.sees("There is a 32 GB memory card with other files (vfat HOLIDAY). It is not used.")
        .await;
    t.picture("card-other").await;
    t.on_a_phone("card-phone").await;
    t.click("#memory-button").await;
    t.sees("All files on this card are lost").await;
    t.picture("card-password").await;
    t.on_a_phone("card-password-phone").await;
    t.write("#memory-password", "another password").await;
    t.click("#memory-form .danger").await;
    t.sees("The password is not right.").await;
    assert!(d.read("system/card").is_none());
    // Another card is another question.
    says(card("other", "").replace(ID, "0123456789"));
    t.until("!document.querySelector('#memory-form').checkVisibility() && document.querySelector('#memory-button').checkVisibility()")
        .await;
    says(card("other", "contents=ext4\n"));
    t.sees("with other files (ext4)").await;
    t.click("#memory-button").await;
    t.click("#memory-cancel").await;
    t.click("#memory-button").await;
    t.write("#memory-password", PASSWORD).await;
    t.click("#memory-form .danger").await;
    common::eventually("the wish", || {
        d.read("system/card")
            .filter(|w| *w == format!("erase {ID}\n"))
    });
    says(card("erasing", ""));
    t.sees("The memory card is being erased.").await;
    says(card("failed", ""));
    t.sees("The memory card could not be erased.").await;
    says(card("used", "unseen=2\n").replace("on=device", "on=card"));
    t.sees("Images are on the memory card. 2 images are in the device itself.")
        .await;
    t.until("document.querySelector('#memory-button').hidden")
        .await;
    t.picture("card-used").await;
    says("on=card\ncard=gone\n".into());
    t.sees("The memory card was taken out").await;
    t.until("document.querySelector('#images').hidden").await;
    t.click("#memory-button").await;
    t.sees("The device restarts").await;
    assert_eq!(d.read("system/card").as_deref(), Some("restart\n"));
    t.no_errors(&["403 (Forbidden)"]);
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn a_person_installs_an_update_and_goes_back() {
    let d = updates::Device::start("60");
    let mut t = Tab::open(&d.server, &[]).await;
    t.dark(false).await;
    t.setup().await;
    t.settings("updates").await;
    t.sees(&format!("Gluur server {}", gluur_update::this()))
        .await;
    t.until("!document.querySelector('#back-open').checkVisibility() && !document.querySelector('#system-row').checkVisibility()")
        .await;
    let folder = Dir::new();
    let (good, bad) = (
        folder.0.join("gluur-9.0.1.update"),
        folder.0.join("other.update"),
    );
    std::fs::write(&good, updates::update("9.0.1")).unwrap();
    std::fs::write(&bad, updates::signed("9.0.1", "sim", b"x", 2)).unwrap();
    t.click("#update-new").await;
    // What it says is shown at once, but only the device knows whether that is true.
    let text = folder.0.join("text.update");
    std::fs::write(&text, "GLUUR UPDATE 1\nand nothing else").unwrap();
    t.choose("#update-file", &text).await;
    t.sees("This file is not an update for Gluur").await;
    let other = folder.0.join("cube.update");
    std::fs::write(&other, updates::signed("9.0.1", "nanokvm-cube", b"x", 0)).unwrap();
    t.choose("#update-file", &other).await;
    t.sees("This update is for nanokvm-cube, and this device is sim.")
        .await;
    let parts = updates::parts("9.0.1", b"x");
    let other = folder.0.join("system.update");
    std::fs::write(&other, updates::system("9.0.1", "9.0.1", "sim", parts, 0)).unwrap();
    t.choose("#update-file", &other).await;
    t.sees("This device can only get a new version of the server")
        .await;
    t.choose("#update-file", &bad).await;
    t.sees("The device does not restart, only the server does")
        .await;
    t.write("#update-password", PASSWORD).await;
    t.click("#update button").await;
    t.sees("This update is not signed by the makers of Gluur")
        .await;
    t.js("document.querySelector('#update').scrollIntoView()")
        .await;
    t.picture("update-light").await;
    t.choose("#update-file", &good).await;
    t.click("#update button").await;
    t.sees("Starting the new version").await;
    t.picture("update-restart-light").await;
    t.until("document.querySelector('#login')?.checkVisibility() === true")
        .await;
    t.write("#login-password", PASSWORD).await;
    t.click("#login button").await;
    t.sees("1280 \u{d7} 720").await;
    d.says("start: version 9.0.1 works and stays", 1);
    t.settings("updates").await;
    t.sees("Gluur server 9.0.1").await;
    t.click("#back-open").await;
    t.sees(&format!("Go back to version {}", gluur_update::this()))
        .await;
    t.write("#back-password", PASSWORD).await;
    t.click("#back button").await;
    t.sees("Starting the version before").await;
    t.until("document.querySelector('#login')?.checkVisibility() === true")
        .await;
    d.says(&format!("start: version {}", gluur_update::this()), 2);
    // While it restarts, the page cannot reach it.
    t.no_errors(&[
        "409 (Conflict)",
        "401 (Unauthorized)",
        "ERR_CONNECTION",
        "WebSocket",
        "ERR_EMPTY_RESPONSE",
    ]);
}

/// The device restarts with a new system. Nobody can use the first one in time, and then the next one stays.
/// Somebody else updates the device while a page is open.
#[tokio::test]
#[ignore = "needs a browser"]
async fn an_open_page_loads_the_new_version_and_knows_a_new_input_role() {
    let d = updates::Device::start("60");
    let mut t = Tab::open(&d.server, &[]).await;
    t.setup().await;
    let works = "!document.querySelector('#keyboard').disabled";
    t.sees("1280 \u{d7} 720").await;
    t.until(works).await;
    t.js("window.before = true").await;
    common::signal(&d.server, "input", rustix::process::Signal::KILL);
    t.sees("Keyboard and mouse do not work at the moment").await;
    t.until(works).await;
    t.until("window.before === true").await;

    let mut c = d.login().await;
    let permit = json!({ "password": PASSWORD });
    let p = c.call("POST", "/api/update/permit", Some(permit)).await.1;
    let r = hyper::Request::builder()
        .method("PUT")
        .uri("/api/update")
        .header("origin", c.origin())
        .header("update-permit", p["permit"].as_str().unwrap());
    let update = http_body_util::Full::from(updates::update("9.0.1"));
    assert_eq!(c.send(r.body(update).unwrap()).await.status(), 200);
    d.runs(2);
    t.until("window.before === undefined || document.querySelector('#login')?.checkVisibility() === true")
        .await;
    if t.js("window.before === true").await == json!(true) {
        t.write("#login-password", PASSWORD).await;
        t.click("#login button").await;
    }
    t.until("window.before === undefined").await;
    t.sees("1280 \u{d7} 720").await;
    t.until(works).await;
}

#[tokio::test]
#[ignore = "needs a browser"]
async fn a_person_updates_the_whole_system() {
    let mut d = updates::Device::with_systems("8");
    let mut t = Tab::open(&d.server, &[]).await;
    t.dark(false).await;
    t.setup().await;
    let folder = Dir::new();
    let make = |version: &str| {
        let file = folder.0.join(format!("system-{version}.update"));
        let parts = updates::parts(version, updates::program());
        std::fs::write(&file, updates::system(version, "9.0.0", "sim", parts, 0)).unwrap();
        file
    };
    for version in ["1.1.0", "1.2.0"] {
        if version == "1.1.0" {
            t.settings("updates").await;
        }
        t.sees("System 1.0.0").await;
        t.click("#update-new").await;
        t.choose("#update-file", &make(version)).await;
        t.sees(&format!("This is system {version}, with version 9.0.0"))
            .await;
        t.sees("The device restarts: picture, keyboard and mouse are gone for about a minute")
            .await;
        t.write("#update-password", PASSWORD).await;
        t.js("document.querySelector('#version').scrollIntoView()")
            .await;
        t.picture(&format!("system-{version}-light")).await;
        t.click("#update button").await;
        t.sees("The device restarts with the new system").await;
        if version == "1.1.0" {
            d.restarts_in_vain(|_| {});
        } else {
            d.restarts();
        }
        t.until("document.querySelector('#login')?.checkVisibility() === true")
            .await;
        t.write("#login-password", PASSWORD).await;
        t.click("#login button").await;
        if version == "1.1.0" {
            // It opens by itself, once.
            t.sees("System 1.1.0 was not ready in time, so this one came back.")
                .await;
            t.picture("system-failed-light").await;
            t.call("Page.reload", json!({})).await;
            t.sees("1280 \u{d7} 720").await;
            t.settings("updates").await;
        }
    }
    t.sees("1280 \u{d7} 720").await;
    d.says("start: this system works and stays", 1);
    t.settings("updates").await;
    t.sees("System 1.2.0").await;
    t.until("!document.querySelector('#update-failed').checkVisibility()")
        .await;
    t.sees("The last change worked: what is new here runs and stays.")
        .await;
    // It asks first, and "Cancel" changes nothing.
    t.click("#system-back-open").await;
    t.sees("Go back to system 1.0.0?").await;
    t.click("#system-back .update-cancel").await;
    t.until("!document.querySelector('#system-back').checkVisibility()")
        .await;
    t.click("#system-back-open").await;
    t.sees("Go back to system 1.0.0").await;
    t.write("#system-back-password", PASSWORD).await;
    t.picture("system-back-light").await;
    t.click("#system-back button").await;
    t.sees("The device restarts with the system before").await;
    d.restarts();
    t.until("document.querySelector('#login')?.checkVisibility() === true")
        .await;
    t.write("#login-password", PASSWORD).await;
    t.click("#login button").await;
    d.says("start: this system works and stays", 1);
    t.no_errors(&[
        "401 (Unauthorized)",
        "ERR_CONNECTION",
        "WebSocket",
        "ERR_EMPTY_RESPONSE",
    ]);
}

const UPDATES: &str = "https://gluur.github.io/updates.json";

impl Tab {
    /// Waits until the page asks for the list of updates, and answers instead of the internet.
    async fn answer(&mut self, status: u32, body: &str) {
        let id = self.asks().await;
        let headers = [
            json!({ "name": "access-control-allow-origin", "value": "*" }),
            json!({ "name": "content-type", "value": "application/json" }),
        ];
        let body = base64::engine::general_purpose::STANDARD.encode(body);
        let p = json!({ "requestId": id, "responseCode": status, "responseHeaders": headers, "body": body });
        self.call("Fetch.fulfillRequest", p).await;
    }

    /// The number of a request to the outside. It must be the right one, and say nothing about us.
    async fn asks(&mut self) -> Value {
        let end = Instant::now() + Duration::from_secs(10);
        while self.asked.is_empty() {
            assert!(Instant::now() < end, "the page did not ask");
            self.js("0").await;
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let p = self.asked.remove(0);
        let r = &p["request"];
        assert_eq!((&r["url"], &r["method"]), (&json!(UPDATES), &json!("GET")));
        let headers = r["headers"].to_string().to_lowercase();
        assert!(
            !headers.contains("cookie") && !headers.contains("referer"),
            "{headers}"
        );
        p["requestId"].clone()
    }
}

/// One button, and nothing else: no file, no password and no second question.
#[tokio::test]
#[ignore = "needs a browser"]
async fn a_person_installs_the_new_version_with_one_button() {
    use sha2::Digest;
    let parts = updates::parts("1.1.0", updates::program());
    let file = updates::system("1.1.0", "9.0.0", "sim", parts, 0);
    let sum = sha2::Sha256::digest(&file);
    let sum: String = sum.iter().map(|b| format!("{b:02x}")).collect();
    let list = json!([{
        "kind": "system", "version": "1.1.0", "server": "9.0.0", "boards": ["sim"],
        "file": { "name": "gluur-sim-1.1.0.update", "size": file.len(), "sha256": sum }
    }]);
    let site = site::Site::start(site::list(&list));
    let mut cut = site::Files::new(file.clone());
    cut.data.truncate(file.len() / 3);
    site.has(cut);
    let mut d = updates::Device::looking(&site.option(3_600_000));
    let mut t = Tab::empty(&[]).await;
    t.call(
        "Fetch.enable",
        json!({ "patterns": [{ "urlPattern": "*gluur.github.io*" }] }),
    )
    .await;
    t.go(&d.server.address.to_string()).await;
    t.dark(false).await;
    t.setup().await;
    // The daily look is off, so the browser looks.
    t.settings("updates").await;
    t.click("#look").await;
    let list = json!({ "format": 1, "releases": list });
    t.answer(200, &list.to_string()).await;
    t.sees("Version 1.1.0 is available.").await;
    t.sees(
        "Then picture, keyboard and mouse are gone for about a minute. The computer keeps running.",
    )
    .await;
    let top = "document.querySelector('#pages').scrollTop = 0";
    t.js(top).await;
    t.picture("fetch-found-light").await;
    t.on_a_phone("fetch-found-phone").await;
    t.dark(true).await;
    t.picture("fetch-found-dark").await;
    t.dark(false).await;
    let button = "document.querySelector('#news-install')";
    assert_eq!(
        t.js(&format!("{button}.textContent")).await,
        "Install 1.1.0"
    );

    t.click("#news-install").await;
    t.sees("The connection to GitHub ended too early.").await;
    t.until(&format!(
        "{button}.textContent === 'Try again' && {button}.checkVisibility()"
    ))
    .await;
    t.sees("If the device has no way to GitHub, download the file with this browser")
        .await;
    t.picture("fetch-failed-light").await;
    t.on_a_phone("fetch-failed-phone").await;

    let pause = Duration::from_millis(20);
    site.has(site::Files {
        pause,
        ..site::Files::new(file)
    });
    t.click("#news-install").await;
    t.until("document.querySelector('#fetch-bar').value > 30")
        .await;
    t.sees("Version 1.1.0 is being installed").await;
    assert_eq!(t.js(&format!("{button}.checkVisibility()")).await, false);
    t.picture("fetch-download-light").await;
    t.on_a_phone("fetch-download-phone").await;
    // Somebody who loads the page again sees how far it is.
    t.call("Page.reload", json!({})).await;
    t.until("document.querySelector('#fetch-bar')?.value > 40")
        .await;
    t.sees("Getting the update:").await;
    t.sees("The device restarts with the new system").await;
    t.picture("fetch-restart-light").await;
    t.on_a_phone("fetch-restart-phone").await;
    d.restarts();
    t.until("document.querySelector('#login')?.checkVisibility() === true")
        .await;
    t.sees("The device is back after the update.").await;
    t.picture("fetch-login-light").await;
    t.on_a_phone("fetch-login-phone").await;
    t.write("#login-password", PASSWORD).await;
    t.click("#login button").await;
    // The page of the updates opens by itself, once.
    t.sees("Version 1.1.0 is installed and works.").await;
    t.sees("System 1.1.0").await;
    t.until("!document.querySelector('#update-news').checkVisibility()")
        .await;
    t.js(top).await;
    t.picture("fetch-done-light").await;
    t.on_a_phone("fetch-done-phone").await;
    t.click("#settings-close").await;
    t.until("location.hash === ''").await;
    t.js("window.before = true").await;
    t.call("Page.reload", json!({})).await;
    t.until("window.before === undefined").await;
    t.sees("1280 \u{d7} 720").await;
    assert_eq!(
        t.js("document.querySelector('#settings').open").await,
        false
    );
    assert!(t.asked.is_empty(), "the browser asked again");
}

#[tokio::test]
#[ignore = "needs a browser"]
async fn the_browser_and_the_device_look_for_updates_only_when_asked() {
    let site = site::Site::start(site::list(&json!([
        { "kind": "system", "version": "1.4.0", "server": "9.0.0", "boards": ["sim"] }
    ])));
    let d = updates::Device::looking(&site.option(3_600_000));
    let mut t = Tab::empty(&[]).await;
    t.call(
        "Fetch.enable",
        json!({ "patterns": [{ "urlPattern": "*gluur.github.io*" }] }),
    )
    .await;
    t.go(&d.server.address.to_string()).await;
    t.dark(false).await;
    t.setup().await;
    t.settings("updates").await;
    t.sees("System 1.0.0").await;
    assert_eq!(
        t.js("document.querySelector('#look-auto').checked").await,
        false
    );
    assert!(t.asked.is_empty(), "nobody asked for that");

    // Everything in the list is text of strangers.
    let list = json!({ "format": 1, "releases": [
        { "kind": "system", "version": "1.1.0", "server": "9.0.0", "boards": ["sim"], "link": "https://example.com/" },
        { "kind": "system", "version": "1.2.0", "server": "9.0.0", "boards": ["nanokvm-cube", "sim"] },
        { "kind": "system", "version": "1.3.0-dev.1", "server": "9.0.0", "boards": ["sim"] },
        { "kind": "system", "version": "7.0.0", "server": "9.0.0", "boards": ["nanokvm-cube"] },
        { "kind": "system", "version": "7.0.0", "server": "0.0.1", "boards": ["sim"] },
        { "kind": "system", "version": "<img src=x onerror=alert(1)>", "server": "9.0.0", "boards": ["sim"] },
        { "kind": "server", "version": "9.0.1", "boards": ["sim"] },
        { "kind": "server", "version": "9.0.2/../../x", "boards": ["sim"] },
        { "kind": "other", "version": "9.0.3", "boards": ["sim"] },
        null, 3, [], {}
    ] });
    t.click("#look").await;
    t.answer(200, &list.to_string()).await;
    t.sees("There is something newer").await;
    let found = t
        .js("[...document.querySelectorAll('#update-news a')].map((a) => `${a.textContent} ${a.href} ${a.rel}`)")
        .await;
    let link = |v: &str| format!("https://gluur.github.io/updates/#{v} noopener noreferrer");
    assert_eq!(
        found,
        json!([
            format!("What is new {}", link("1.2.0")),
            format!("download the file {}", link("1.2.0"))
        ])
    );
    assert_eq!(
        t.js("[...document.querySelectorAll('#update-news button')].map((b) => b.textContent)")
            .await,
        json!(["Install 1.2.0", "Install only version 9.0.1 of the server"])
    );
    t.sees("Version 1.2.0 is available.").await;
    t.sees("It is a new system, with version 9.0.0 of the server.")
        .await;
    let dots = "[...document.querySelectorAll('#settings-news, #menu-news')].map((e) => e.checkVisibility())";
    assert_eq!(t.js(dots).await, json!([true, true]));
    t.js("document.querySelector('#pages').scrollTop = 0").await;
    t.picture("look-light").await;

    // Before the first release there is none.
    t.click("#look").await;
    t.answer(404, "<html>Not found").await;
    t.sees("There is no list of updates yet. It comes with the first release.")
        .await;
    t.js("document.querySelector('#look-part').scrollIntoView()")
        .await;
    t.picture("look-none-light").await;
    // Only a build for tests accepts test keys, and it says so.
    t.sees("This is a build for tests. It accepts updates that are signed with test keys")
        .await;
    for (status, body) in [
        (500, "{}".to_owned()),
        (200, "<html>".into()),
        (200, "null".into()),
        (200, "{\"format\":2,\"releases\":[]}".into()),
        (200, format!("{list}{}", " ".repeat(70000))),
    ] {
        t.click("#look").await;
        t.answer(status, &body).await;
        t.sees("The list of updates cannot be read").await;
        assert_eq!(
            t.js("document.querySelector('#update-news').checkVisibility() || document.querySelector('#menu-news').checkVisibility()")
                .await,
            false
        );
    }
    t.click("#look").await;
    t.answer(200, "{\"format\":1,\"releases\":[]}").await;
    t.sees("There is nothing newer").await;

    // From now on the device does it by itself. The browser asks nobody.
    assert_eq!(site.seen().questions, 0);
    t.click("#look-auto").await;
    t.sees("The device has not read the list yet").await;
    t.js("new Promise((done) => setTimeout(done, 12000))").await;
    t.call("Page.reload", json!({})).await;
    t.sees("1280 \u{d7} 720").await;
    // The address led to the same page of the settings.
    t.until("document.querySelector('#page-updates')?.checkVisibility()")
        .await;
    t.click("#settings-close").await;
    // Under the bar, and not over the picture. The keys still go to the computer.
    t.until("document.querySelector('#news').checkVisibility()")
        .await;
    t.sees("Version 1.4.0 is available.").await;
    let below = "document.querySelector('#news').getBoundingClientRect().bottom <= document.querySelector('#stage').getBoundingClientRect().top && document.activeElement === document.querySelector('#stage')";
    t.until(below).await;
    t.picture("news").await;
    t.click("#news a").await;
    t.until("document.querySelector('#page-updates').checkVisibility() && location.hash === '#settings/updates'")
        .await;
    t.click("#settings-close").await;
    t.until("location.hash === ''").await;
    t.click("#news-later").await;
    t.until("!document.querySelector('#news').checkVisibility() && document.querySelector('#settings-news').checkVisibility()")
        .await;
    t.call("Page.reload", json!({})).await;
    t.sees("1280 \u{d7} 720").await;
    t.until("document.querySelector('#settings-news')?.checkVisibility()")
        .await;
    assert_eq!(
        t.js("document.querySelector('#news').checkVisibility()")
            .await,
        false
    );
    t.settings("updates").await;
    t.sees("Last looked on").await;
    t.sees("Version 1.4.0 is available.").await;
    t.sees("It is a new system, with version 9.0.0 of the server.")
        .await;
    t.js("document.querySelector('#look-part').scrollIntoView()")
        .await;
    t.picture("look-device-light").await;
    t.js("document.querySelector('#pages').scrollTop = 0").await;
    t.picture("updates-light").await;
    t.dark(true).await;
    t.picture("updates-dark").await;
    t.dark(false).await;
    t.click("#look-auto").await;
    t.until("!document.body.innerText.includes('Version 1.4.0')")
        .await;
    assert_eq!(
        t.js("document.querySelector('#look-auto').checked").await,
        false
    );
    assert!(t.asked.is_empty(), "the browser asked");

    // The page can reach nothing else outside, not even on the same site.
    for other in [
        "https://gluur.github.io/",
        "https://gluur.github.io/updates.json/x",
        "https://example.com/",
    ] {
        let code = format!("fetch('{other}').then(() => 'read', () => 'refused')");
        assert_eq!(t.js(&code).await, "refused", "{other}");
    }
    let code = "import('/source/releases.js').then(({ isNewer }) => ['1.0.0-dev.1', '1.0.0-dev.2', '1.0.0-dev.10', '1.0.0-rc', '1.0.0-rc.1', '1.0.0', '1.0.1', '1.10.0', '2.0.0'].every((a, i, all) => all.every((b, j) => isNewer(a, b) === i > j)) && !isNewer('1.0', '0.1.0') && !isNewer('01.0.0', '0.1.0') && isNewer('1.0.1', '1.0.0+3.gabc'))";
    assert_eq!(t.js(code).await, true);
    t.no_errors(&[
        "404 (Not Found)",
        "500 (Internal Server Error)",
        "Content Security Policy",
        "Content-Security-Policy",
    ]);
}

#[tokio::test]
#[ignore = "needs a browser"]
async fn missing_storage_is_explained() {
    let missing = ["--versions", "/dev/null/v", "--images", "/dev/null/i"];
    let mut server = Server::with(&missing);
    let mut t = Tab::open(&server, &[]).await;
    // Nobody can say whether it is new, so it offers nothing.
    t.sees("The settings of this device cannot be read").await;
    t.until("!document.querySelector('#setup').checkVisibility()")
        .await;
    t.picture("settings-lost").await;
    server.restart(&[]);
    server.owner().await;
    server.restart(&missing);
    let mut t = Tab::open(&server, &[]).await;
    t.until("document.querySelector('#login')?.checkVisibility() === true")
        .await;
    t.write("#login-password", PASSWORD).await;
    t.click("#login button").await;
    t.click("#drive-open").await;
    t.sees("The storage for images is missing or damaged").await;
    t.picture("drive-missing").await;
    t.settings("updates").await;
    t.sees("The storage for updates is missing or damaged")
        .await;
    t.no_errors(&["503 (Service Unavailable)"]);
}

#[tokio::test]
#[ignore = "needs a browser"]
async fn a_person_changes_the_network() {
    let server = Server::with(&["--network-trial", "9"]);
    let mut t = Tab::open(&server, &[]).await;
    t.dark(false).await;
    t.setup().await;
    t.settings("network").await;
    t.sees("192.0.2.10").await;
    t.sees("02:6b:76:6d:00:01").await;
    // There is no wireless network yet, so there is nothing to turn off.
    t.until("!document.querySelector('[aria-controls=wifi-off]').checkVisibility()")
        .await;
    t.click("[aria-controls=wifi]").await;
    // It searches by itself. The names come from strangers, so they must stay text.
    t.sees("Caf\u{e9} <b>\"1\"</b> (open, everybody can listen)")
        .await;
    t.js("document.querySelector('#network').scrollIntoView()")
        .await;
    t.picture("network-wifi-light").await;
    t.write("#wifi-secret", "wrong password").await;
    t.write("#wifi-password", PASSWORD).await;
    t.click("#wifi button.main").await;
    t.sees("Check above that they work").await;
    t.sees("Not connected").await;
    t.until("!document.querySelector('[aria-controls=wired]').checkVisibility()")
        .await;
    // Nobody keeps that.
    t.sees("so the ones before are back").await;
    t.click("[aria-controls=wifi]").await;
    t.write("#wifi-secret", "correct horse").await;
    t.write("#wifi-password", PASSWORD).await;
    t.click("#wifi button.main").await;
    t.sees("198.51.100.23").await;
    t.sees("Strong").await;
    t.js("document.querySelector('#network').scrollIntoView()")
        .await;
    t.picture("network-trial-light").await;
    t.click("#network-keep").await;
    t.until("!document.querySelector('#network-trial').checkVisibility()")
        .await;

    // It asks before it turns Wi-Fi off, and "Cancel" changes nothing.
    t.click("[aria-controls=wifi-off]").await;
    t.sees("Turn Wi-Fi off?").await;
    t.click("#wifi-off .network-cancel").await;
    t.until("!document.querySelector('#wifi-off').checkVisibility()")
        .await;

    // A fixed address, and a mistake first.
    t.click("[aria-controls=wired]").await;
    t.click("#wired-fixed").await;
    t.write("#wired-address", "192.0.2.77").await;
    t.write("#wired-router", "192.0.3.1").await;
    t.write("#wired-password", PASSWORD).await;
    t.click("#wired button.main").await;
    t.sees("must be in the same network").await;
    t.js("document.querySelector('#wired-router').value = ''")
        .await;
    t.write("#wired-router", "192.0.2.1").await;
    t.size(390, 844, true).await;
    t.dark(true).await;
    t.js("document.querySelector('#wired').scrollIntoView()")
        .await;
    t.fits(390).await;
    t.picture("network-fixed-phone-dark").await;
    t.click("#wired button.main").await;
    t.sees("Check above that they work").await;
    // Somebody who opens the page at the new address sees at once what to do.
    t.js("location.reload()").await;
    t.sees("Check above that they work").await;
    t.click("#network-keep").await;
    t.until("!document.querySelector('#network-trial').checkVisibility()")
        .await;
    t.sees("192.0.2.77").await;
    let used = common::lines(&server.dir.0.join("sim/sim-network.log"));
    let last = used.last().unwrap();
    assert!(
        last.starts_with("wired 192.0.2.77/24") && last.contains("\"Home\" with a password"),
        "{used:?}"
    );
    t.no_errors(&["422 (Unprocessable", "WebSocket"]);
}

/// A certificate for this name, and its key.
fn certificate(name: &str) -> (String, String) {
    let made = rcgen::generate_simple_self_signed([name.to_owned()]).unwrap();
    (made.cert.pem(), made.signing_key.serialize_pem())
}

/// After an update from a version that made P-256 certificates. The picture comes with a P-384 certificate too.
#[tokio::test]
#[ignore = "needs Chromium"]
async fn a_new_certificate_after_an_update_is_explained() {
    let dir = Dir::new();
    let (cert, key) = certificate("gluur.local");
    std::fs::create_dir_all(dir.0.join("web")).unwrap();
    std::fs::write(dir.0.join("web/tls.crt"), cert).unwrap();
    std::fs::write(dir.0.join("web/tls.key"), key).unwrap();
    let server = Server::in_folder(dir, &[]);
    let mut t = Tab::open(&server, &[]).await;
    t.dark(false).await;
    t.setup().await;
    // Chromium knows the key exchange against quantum computers.
    t.call("Network.enable", json!({})).await;
    t.js("window.before = true; location.reload()").await;
    // The page before has the same text, so wait until it is gone.
    t.until("!window.before && document.body?.innerText.includes('1280 \u{d7} 720') === true")
        .await;
    assert!(
        !t.groups.is_empty() && t.groups.iter().all(|g| g == "X25519MLKEM768"),
        "{:?}",
        t.groups
    );
    // Over WebRTC, whose certificate is of the same kind.
    t.until("document.querySelector('video').currentTime > 0.5")
        .await;
    t.settings("device").await;
    t.sees("Programs that have a copy of it in a file need the new one.")
        .await;
    t.js("document.querySelector('#certificate-renewed').scrollIntoView({ block: 'center' })")
        .await;
    t.picture("certificate-renewed").await;
    t.size(360, 740, true).await;
    t.fits(360).await;
    t.picture("phone-certificate-renewed").await;
    t.no_errors(&[]);
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn a_mistake_on_the_card_is_explained() {
    let mut server = Server::start();
    server.import(Some("[admin]\nname = \"hunter2\"\n"));
    server.restart(&[]);
    let mut t = Tab::open(&server, &[]).await;
    t.sees("The settings on the card do not work").await;
    t.sees("gluur.toml, has a mistake").await;
    let shown = "[...document.querySelectorAll('#setup, #login, #card-unreadable')].some(e => e.checkVisibility())";
    assert_eq!(t.js(shown).await, false);
    let text = t.js("document.body.innerText").await;
    assert!(!text.as_str().unwrap().contains("hunter2"));
    t.dark(false).await;
    t.picture("card-light").await;
    t.size(360, 740, true).await;
    t.fits(360).await;
    t.picture("phone-card").await;
    t.click("#card-retry").await;
    t.sees("The settings on the card do not work").await;
    t.no_errors(&[]);

    let card = server.dir.0.join("card");
    std::fs::rename(card.join("gluur.toml"), card.join("gluur.toml.txt")).unwrap();
    assert_eq!(server.import(None), Some(1));
    server.restart(&[]);
    let mut t = Tab::open(&server, &[]).await;
    t.sees("has the wrong name. It must be gluur.toml. Windows may hide")
        .await;
    let shown = "[...document.querySelectorAll('#setup, #login, #card-mistake, #card-unreadable')].some(e => e.checkVisibility())";
    assert_eq!(t.js(shown).await, false);
    t.size(360, 740, true).await;
    t.fits(360).await;
    t.picture("phone-card-name").await;
    t.no_errors(&[]);
}

#[tokio::test]
#[ignore = "needs a browser"]
async fn the_setup_asks_once_whether_to_look_for_updates() {
    let d = updates::Device::start("60");
    let mut t = Tab::open(&d.server, &[]).await;
    t.dark(false).await;
    t.sees("Look for updates every day?").await;
    t.write("#setup-password", PASSWORD).await;
    t.write("#setup-again", PASSWORD).await;
    t.picture("setup-look").await;
    // Nothing is chosen before, and without an answer it does not go on.
    let none = "!document.querySelector('#setup-look-yes').checked && !document.querySelector('#setup-look-no').checked";
    assert_eq!(t.js(none).await, true);
    t.click("#setup button").await;
    t.until("document.querySelector('#setup').matches(':invalid')")
        .await;
    a_moment().await;
    assert_eq!(
        t.js("fetch('/api/state').then((r) => r.json()).then((s) => s.setup)")
            .await,
        true
    );
    t.click("#setup-look-yes").await;
    t.click("#setup button").await;
    t.sees("1280 \u{d7} 720").await;
    t.settings("updates").await;
    t.until("document.querySelector('#look-auto').checked")
        .await;
    t.click("#look-auto").await;
    t.sees("The daily look is off.").await;
    // Nobody is asked a second time.
    t.call("Page.reload", json!({})).await;
    t.sees("The daily look is off.").await;
    assert_eq!(
        t.js("document.querySelector('#setup-look')?.checkVisibility() ?? false")
            .await,
        false
    );
    t.no_errors(&[]);
}

#[tokio::test]
#[ignore = "needs a browser"]
async fn the_settings_have_a_menu_for_mouse_keys_and_small_screens() {
    let server = Server::start();
    let mut t = Tab::open(&server, &[]).await;
    t.dark(false).await;
    t.setup().await;
    let shown = "[...document.querySelectorAll('.page')].filter((e) => e.checkVisibility()).map((e) => e.id).join()";
    let is = |page: &str| format!("{shown} === '{page}'");
    let focus =
        |link: &str| format!("document.activeElement?.getAttribute('href') === '#settings/{link}'");
    t.click("#settings-open").await;
    t.until(&is("page-video")).await;
    t.until("document.querySelectorAll('#menu li').length && [...document.querySelectorAll('#menu li')].every((e) => e.checkVisibility())")
        .await;
    assert_eq!(
        t.js("[...document.querySelectorAll('#menu li, #menu button')].filter((e) => e.checkVisibility()).map((e) => e.innerText.trim())").await,
        json!(["Video", "Your account", "Users", "AI agents", "Network", "Time", "Device", "Updates", "Log out"])
    );
    for page in [
        "account", "users", "agents", "network", "time", "device", "updates",
    ] {
        t.settings(page).await;
        t.until(&is(&format!("page-{page}"))).await;
        t.until(&format!("location.hash === '#settings/{page}'"))
            .await;
        // Exactly one is the current one, for a screen reader.
        assert_eq!(
            t.js("[...document.querySelectorAll('#menu [aria-current=page]')].map((e) => e.getAttribute('href'))").await,
            json!([format!("#settings/{page}")])
        );
        t.picture(&format!("settings-{page}")).await;
    }
    // With keys alone.
    t.js("document.querySelector('#menu a').focus()").await;
    t.key("rawKeyDown", "Tab", "Tab", 0).await;
    t.key("keyUp", "Tab", "Tab", 0).await;
    t.until(&focus("account")).await;
    t.key("keyDown", "Enter", "Enter", 0).await;
    t.key("keyUp", "Enter", "Enter", 0).await;
    t.until(&is("page-account")).await;
    // The way back in the browser goes back, and out of the settings at the end.
    t.js("history.back()").await;
    t.until(&is("page-updates")).await;
    t.click("#settings-close").await;
    t.until("location.hash === '' && document.activeElement === document.querySelector('#stage')")
        .await;
    // An address leads to its page, and a wrong one to the first.
    t.js("location.hash = '#settings/network'").await;
    t.until(&is("page-network")).await;
    t.js("location.hash = '#settings/nothing'").await;
    t.until(&is("page-video")).await;
    t.js("location.hash = ''").await;
    t.until("!document.querySelector('#settings').open").await;

    t.size(360, 740, true).await;
    t.click("#settings-open").await;
    t.until(&is("")).await;
    t.picture("settings-phone-menu").await;
    t.click("#menu a[href='#settings/device']").await;
    t.until(&is("page-device")).await;
    t.until("document.activeElement === document.querySelector('#page-device h2')")
        .await;
    t.fits(360).await;
    t.picture("settings-phone-device").await;
    t.click("#settings-back").await;
    t.until(&is("")).await;
    t.until(&focus("device")).await;
    t.no_errors(&[]);
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn an_administrator_erases_all_settings() {
    let d = Device::prepared(|f| {
        std::fs::write(f.join("gluur-factory-reset"), "possible\n").unwrap();
    });
    let mut t = Tab::open(&d.server, &[]).await;
    t.dark(false).await;
    t.setup().await;
    t.settings("device").await;
    t.sees("Factory reset").await;
    t.js("document.querySelector('#reset summary').click(); document.querySelector('#reset').scrollIntoView()")
        .await;
    t.sees("The next person who opens the page becomes the administrator.")
        .await;
    t.picture("reset").await;
    t.size(360, 740, true).await;
    t.fits(360).await;
    t.picture("phone-reset").await;
    t.size(1280, 800, false).await;
    t.write("#reset-password", "another password").await;
    t.click("#reset-form button").await;
    t.sees("The password is not right.").await;
    assert_eq!(d.read("system/factory-reset"), None);
    t.js("document.querySelector('#reset-password').value = ''")
        .await;
    t.click("#reset-images").await;
    t.write("#reset-password", PASSWORD).await;
    t.click("#reset-form button").await;
    t.sees("The device erases its settings").await;
    t.picture("reset-restart").await;
    let wish = d.read("system/factory-reset");
    assert_eq!(wish.as_deref(), Some("erase images\n"));
    t.no_errors(&["403"]);
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn a_person_uses_an_acme_server() {
    let site = site::Site::start(site::Does::Silent);
    let option = site.option(3_600_000);
    let server = Server::with(&["--look-instead", &option]);
    let ca = ca::Ca::start();
    let mut t = Tab::open(&server, &[]).await;
    t.dark(false).await;
    t.setup().await;
    t.settings("device").await;
    t.click("#acme-new").await;
    t.until("document.querySelector('#acme-names').value === 'gluur.local'")
        .await;
    t.write("#acme-address", &ca.address()).await;
    t.write("#acme-password", PASSWORD).await;
    t.click("#acme-send").await;
    t.sees("Is this the root certificate of your server?").await;
    t.js("document.querySelector('#acme').scrollIntoView()")
        .await;
    t.picture("acme").await;
    t.size(360, 740, true).await;
    t.fits(360).await;
    t.picture("phone-acme").await;
    t.size(1280, 800, false).await;
    // The server does not find the device. What the person typed stays.
    t.click("#acme-send").await;
    t.sees("The server did not find this device").await;
    t.picture("acme-problem").await;
    ca.rules().device = Some(server.address);
    t.js("window.before = true").await;
    t.click("#acme-send").await;
    t.until(
        "window.before === undefined && document.querySelector('#page-device')?.checkVisibility()",
    )
    .await;
    t.sees("From your ACME server").await;
    t.sees("The device gets the next one by itself").await;
    t.js("document.querySelector('#certificate-title').scrollIntoView()")
        .await;
    t.picture("acme-works").await;
    // Now the form has everything but the password.
    t.click("#acme-new").await;
    t.sees("Is this the root certificate of your server?").await;
    t.click("#acme-cancel").await;
    t.click("#certificate-remove").await;
    t.sees("The device does not ask the ACME server any more.")
        .await;
    t.write("#certificate-reset-password", PASSWORD).await;
    t.js("window.before = true").await;
    t.click("#certificate-reset button").await;
    t.until(
        "window.before === undefined && document.querySelector('#page-device')?.checkVisibility()",
    )
    .await;
    t.sees("Made by this device").await;
    t.no_errors(&[]);
}
