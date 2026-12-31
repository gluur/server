//! Certificates from an ACME server of the owner, with one that stands for all of them. See notes/acme.md for the tests with real ones.

#[path = "common/ca.rs"]
mod ca;
mod common;
#[path = "common/site.rs"]
mod site;

use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use ca::{Ca, Rules, visit};
use common::{PASSWORD, Server};
use gluur_client::Client;
use hyper::StatusCode;
use serde_json::{Value, json};
use site::{Does, Site};

const FILE: &str = "web/acme.toml";

struct Test {
    ca: Ca,
    server: Server,
    c: Client,
    option: String,
    // It holds the files for the option.
    _site: Site,
}

impl Test {
    /// An hour has so many milliseconds.
    async fn new(hour: u32) -> Self {
        let site = Site::start(Does::Silent);
        let option = site.option(hour);
        let server = Server::with(&["--look-instead", &option]);
        let c = server.owner().await;
        let ca = Ca::start();
        ca.rules().device = Some(server.address);
        Test {
            ca,
            server,
            c,
            option,
            _site: site,
        }
    }

    fn form(&self) -> Value {
        json!({
            "address": self.ca.address(), "names": ["kvm.example.org"], "contact": "", "outside": null,
            "root": self.ca.root(), "terms": false, "password": PASSWORD,
        })
    }

    async fn send(&mut self, form: &Value) -> (StatusCode, Value) {
        self.c.call("POST", "/api/acme", Some(form.clone())).await
    }

    async fn state(&mut self) -> Value {
        let (status, v) = self.c.call("GET", "/api/acme", None).await;
        assert_eq!(status, StatusCode::OK);
        v
    }

    async fn until(&mut self, what: &str, f: impl Fn(&Value) -> bool) -> Value {
        self.within(600, what, f).await
    }

    /// For real servers and real lives of certificates.
    async fn until_long(&mut self, what: &str, f: impl Fn(&Value) -> bool) -> Value {
        self.within(1600, what, f).await
    }

    async fn within(&mut self, times: u32, what: &str, f: impl Fn(&Value) -> bool) -> Value {
        let mut last = Value::Null;
        for _ in 0..times {
            last = self.state().await;
            if f(&last) {
                return last;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("did not happen: {what}; last: {last}");
    }

    /// Tries it, and says why it did not work.
    async fn tries(&mut self, form: &Value) -> Option<String> {
        let (status, v) = self.send(form).await;
        assert_eq!((status, &v), (StatusCode::OK, &json!({})));
        let v = self.until("an end", |v| v["busy"] == false).await;
        let why = v["problem"]["why"].as_str().map(str::to_owned);
        assert_eq!(v["worked"], why.is_none(), "{v}");
        why
    }

    /// What programs on other computers have to trust.
    async fn trust(&mut self) -> Value {
        self.c.call("GET", "/api/tokens", None).await.1["trust"].clone()
    }

    async fn certificate(&mut self) -> Value {
        self.c.call("GET", "/api/certificate", None).await.1
    }

    fn file(&self) -> Option<String> {
        std::fs::read_to_string(self.server.dir.0.join(FILE)).ok()
    }

    /// What a browser sees now.
    fn shown(&self) -> Vec<u8> {
        visit(self.server.address, "kvm.example.org", b"http/1.1").unwrap()
    }
}

#[tokio::test]
async fn the_owner_confirms_the_root_and_gets_a_certificate() {
    let mut t = Test::new(3_600_000).await;
    let first = t.certificate().await;
    let before = t.shown();
    let mut form = t.form();
    form["root"] = Value::Null;
    form["password"] = json!("another password");
    let (status, v) = t.send(&form).await;
    assert_eq!(
        (status, &v["error"]),
        (StatusCode::FORBIDDEN, &json!("wrong"))
    );
    form["password"] = json!(PASSWORD);
    let (status, found) = t.send(&form).await;
    assert_eq!(
        (status, &found["root"]),
        (StatusCode::OK, &json!(t.ca.root())),
        "{found}"
    );
    assert_eq!(found["fingerprint"].as_str().unwrap().len(), 95);
    // Nothing was asked for yet.
    assert!(t.ca.seen().accounts.is_empty() && t.file().is_none());

    t.ca.rules().bad_numbers = 2;
    form["root"] = found["root"].clone();
    form["names"] = json!(["KVM.example.org", "192.0.2.7"]);
    form["contact"] = json!("me@example.org");
    assert_eq!(t.tries(&form).await, None);
    assert_eq!(
        t.ca.seen().accounts,
        [json!({ "contact": ["mailto:me@example.org"] })]
    );
    let (proofs, issued) = {
        let seen = t.ca.seen();
        (seen.proofs, seen.issued)
    };
    assert_eq!((proofs, issued), (2, 1));
    let now = t.certificate().await;
    assert_eq!((&now["own"], &now["acme"]), (&json!(true), &json!(true)));
    assert_eq!(
        now["about"]["names"],
        json!(["kvm.example.org", "192.0.2.7"])
    );
    assert!(t.shown() != before);
    let trust = t.trust().await;
    assert_eq!(
        (&trust["from"], &trust["pem"], &trust["fingerprint"]),
        (&json!("acme"), &found["root"], &found["fingerprint"])
    );

    // Only root and this role can read the keys, and the page gets none.
    let path = t.server.dir.0.join(FILE);
    let mode = std::fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o7777, 0o600);
    let v = t.state().await;
    assert_eq!(
        (&v["on"], &v["fingerprint"]),
        (&json!(true), &found["fingerprint"])
    );
    assert!(!v.to_string().contains("PRIVATE") && v.get("account").is_none());
    // The proof was for that moment only, and only for its own protocol.
    assert!(visit(t.server.address, "kvm.example.org", b"acme-tls/1").is_err());

    // It is still there after a power cut.
    let shown = t.shown();
    let option = t.option.clone();
    t.server.restart(&["--look-instead", &option]);
    t.c = common::other(&t.server).await;
    assert!(t.shown() == shown && t.state().await["on"] == true);

    let b = json!({ "password": PASSWORD });
    let (status, _) = t.c.call("POST", "/api/certificate/reset", Some(b)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(t.certificate().await["fingerprint"], first["fingerprint"]);
    assert_eq!(t.state().await["on"], false);
    assert!(t.file().is_none());
}

#[tokio::test]
async fn whatever_goes_wrong_changes_nothing() {
    let mut t = Test::new(3_600_000).await;
    let first = t.certificate().await;
    let device = t.server.address;
    let good = Rules {
        device: Some(device),
        ..Rules::default()
    };
    type Change = fn(&mut Rules);
    let all: [(&str, Change); 12] = [
        ("proof", |r| r.device = None),
        ("proof", |r| (r.device, r.leaves_open) = (None, true)),
        ("proof", |r| r.device = Some("127.0.0.1:1".parse().unwrap())),
        ("kind", |r| r.proof = "dns-01"),
        ("terms", |r| r.terms = true),
        ("outside", |r| r.outside = Some("YWJj")),
        ("names", |r| r.refuses = Some((400, "rejectedIdentifier"))),
        ("limit", |r| r.refuses = Some((429, "rateLimited"))),
        ("fit", |r| r.other_name = true),
        ("fit", |r| r.life = (-100, -50)),
        ("site", |r| r.elsewhere = true),
        ("cut", |r| r.closes = true),
    ];
    let form = t.form();
    for (why, change) in all {
        let mut rules = good.clone();
        change(&mut rules);
        *t.ca.rules() = rules;
        assert_eq!(t.tries(&form).await.as_deref(), Some(why));
        assert_eq!(t.certificate().await, first, "{why}");
        assert!(t.file().is_none());
    }
    // The text of the server has no signs that could mean something.
    t.ca.rules().closes = false;
    t.ca.rules().refuses = Some((400, "rejectedIdentifier"));
    t.tries(&form).await;
    assert_eq!(t.state().await["problem"]["text"], "not <b>here</b> never");

    // The certificate of another root, and a server that does not show its own one.
    *t.ca.rules() = good;
    let mut other = form.clone();
    other["root"] = json!(Ca::start().root());
    assert_eq!(t.tries(&other).await.as_deref(), Some("root"));
    t.ca.rules().shows_root = false;
    other["root"] = Value::Null;
    let (_, v) = t.send(&other).await;
    assert_eq!(v["problem"]["why"], "root");
    other["address"] = json!("https://127.0.0.1:1/directory");
    let (_, v) = t.send(&other).await;
    assert_eq!(v["problem"]["why"], "network");
    other["address"] = json!("https://nobody.example/directory");
    let (_, v) = t.send(&other).await;
    assert_eq!(v["problem"]["why"], "name");
    for (part, bad) in [("address", json!("http://a/")), ("names", json!(["*"]))] {
        let mut f = form.clone();
        f[part] = bad;
        let (status, v) = t.send(&f).await;
        let word = json!(format!("acme-{part}"));
        assert_eq!(
            (status, &v["error"]),
            (StatusCode::UNPROCESSABLE_ENTITY, &word)
        );
    }
    // And with the right things it works.
    t.ca.rules().terms = true;
    t.ca.rules().outside = Some("YWJj");
    let mut f = form;
    f["terms"] = json!(true);
    f["outside"] = json!(["number 1", "YWJj"]);
    assert_eq!(t.tries(&f).await, None);
    // The page shows the number, and never the key. With another name the device still has it.
    let v = t.state().await;
    assert!(v["outside"] == "number 1" && !v.to_string().contains("YWJj"));
    f["outside"] = Value::Null;
    f["names"] = json!(["b.example.org"]);
    assert_eq!(t.tries(&f).await, None);
    assert_eq!(
        t.certificate().await["about"]["names"],
        json!(["b.example.org"])
    );
}

#[tokio::test]
async fn the_next_certificate_comes_by_itself_and_an_old_one_ends() {
    let mut t = Test::new(2000).await;
    let first = t.certificate().await["fingerprint"].clone();
    // Two thirds of it are over in two seconds.
    t.ca.rules().life = (-58, 32);
    let form = t.form();
    assert_eq!(t.tries(&form).await, None);
    assert_eq!(t.ca.seen().issued, 1);
    let old = t.certificate().await["fingerprint"].clone();
    t.ca.rules().life = (-60, 86400);
    for _ in 0..200 {
        if t.ca.seen().issued > 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let v = t
        .until("the next one", |v| {
            v["until"].as_u64() > v["due"].as_u64().map(|d| d + 1000)
        })
        .await;
    assert_eq!(v["renewal"], Value::Null);
    assert_ne!(t.certificate().await["fingerprint"], old);
    // Nobody asks again without a reason, and there was only one account.
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(t.ca.seen().issued, 2);

    // Now the server is of no use, and the certificate ends.
    t.ca.rules().life = (-60, 6);
    assert_eq!(t.tries(&form).await, None);
    let last = t.certificate().await["fingerprint"].clone();
    t.ca.rules().device = None;
    let v = t.until("a problem", |v| !v["renewal"].is_null()).await;
    assert_eq!(
        (&v["renewal"]["why"], &v["ended"]),
        (&json!("proof"), &json!(false))
    );
    // The old one stays as long as it is valid.
    assert_eq!(t.certificate().await["fingerprint"], last);
    t.until("the end", |v| v["ended"] == true).await;
    for _ in 0..100 {
        if t.certificate().await["fingerprint"] == first {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let c = t.certificate().await;
    assert_eq!((&c["fingerprint"], &c["acme"]), (&first, &json!(false)));
    // It does not ask all the time: the waits grow.
    let tries = t.ca.seen().orders;
    assert!(tries < 14, "{tries}");
    // The server is there again.
    t.ca.rules().device = Some(t.server.address);
    t.ca.rules().life = (-60, 86400);
    t.until("a new one", |v| v["ended"] == false).await;
    assert_eq!(t.certificate().await["acme"], true);

    // A file from the owner ends all this.
    let key = rcgen::KeyPair::generate().unwrap();
    let cert = rcgen::CertificateParams::new(vec!["a.example.org".into()]).unwrap();
    let text = cert.self_signed(&key).unwrap().pem() + &key.serialize_pem();
    let b = json!({ "text": text, "password": PASSWORD });
    let (status, _) = t.c.call("POST", "/api/certificate", Some(b)).await;
    assert_eq!(status, StatusCode::OK);
    let c = t.certificate().await;
    assert_eq!((&c["own"], &c["acme"]), (&json!(true), &json!(false)));
    assert!(t.state().await["on"] == false && t.file().is_none());
    let trust = t.trust().await;
    assert_eq!(
        (&trust["from"], &trust["fingerprint"]),
        (&json!("owner"), &c["fingerprint"])
    );
    assert!(!trust.to_string().contains("PRIVATE"));

    // One that somebody else signed is not enough for a program, and the device does not know who did.
    let mut root = rcgen::CertificateParams::new(vec![]).unwrap();
    root.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    root.distinguished_name = rcgen::DistinguishedName::new();
    root.distinguished_name
        .push(rcgen::DnType::CommonName, "Root");
    let root = rcgen::CertifiedIssuer::self_signed(root, rcgen::KeyPair::generate().unwrap());
    let cert = rcgen::CertificateParams::new(vec!["a.example.org".into()]).unwrap();
    let cert = cert.signed_by(&key, &root.unwrap()).unwrap();
    let b = json!({ "text": cert.pem() + &key.serialize_pem(), "password": PASSWORD });
    let (status, _) = t.c.call("POST", "/api/certificate", Some(b)).await;
    assert_eq!(status, StatusCode::OK);
    let trust = t.trust().await;
    assert_eq!(
        (&trust["from"], &trust["pem"], &trust["fingerprint"]),
        (&json!("owner"), &Value::Null, &Value::Null)
    );
}

#[tokio::test]
async fn the_server_can_say_when_to_renew_but_not_all_the_time() {
    // The certificate lives a day, so there are 24 "hours" from one to the next: 6 seconds.
    let mut t = Test::new(250).await;
    t.ca.rules().window = Some((-100, -50));
    let form = t.form();
    let begin = std::time::Instant::now();
    assert_eq!(t.tries(&form).await, None);
    while t.ca.seen().issued < 2 && begin.elapsed() < Duration::from_secs(15) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(begin.elapsed() > Duration::from_secs(5), "too soon");
    let name = t.ca.seen().asked_when[0].clone();
    assert_eq!(name.split('.').count(), 2, "{name}");
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert_eq!(t.ca.seen().issued, 2);
    // A person does not have to wait.
    assert_eq!(t.tries(&form).await, None);
    assert_eq!(t.ca.seen().issued, 3);
}

/// A server that wants a wait of any length must neither stop the web role nor the renewal for ever.
#[tokio::test]
async fn no_wait_that_the_server_wants_does_harm() {
    for wait in [u64::MAX, 315_360_000] {
        let mut t = Test::new(1000).await;
        let web = t.server.role("web");
        let device = Some(t.server.address);
        *t.ca.rules() = Rules {
            device,
            again: Some(wait),
            window: Some((5000, 6000)),
            life: (-58, 32),
            ..Rules::default()
        };
        let form = t.form();
        assert_eq!(t.tries(&form).await, None);
        // It asks when to renew, and gets an answer with this wait.
        common::eventually("the question", || {
            (!t.ca.seen().asked_when.is_empty()).then_some(())
        });
        // Then the next one is refused with it, and the question too.
        t.ca.rules().no_time = true;
        t.ca.rules().refuses = Some((429, "rateLimited"));
        let v = t.until("a problem", |v| !v["renewal"].is_null()).await;
        assert_eq!(v["renewal"]["why"], "limit", "{v}");
        let again = v["again"].as_u64().unwrap();
        assert!((86_000..=86_400).contains(&again), "{again}");
        assert_eq!(t.certificate().await["acme"], true);
        t.ca.rules().refuses = None;
        assert_eq!(t.tries(&form).await, None);
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(
            (t.certificate().await["acme"].clone(), t.server.role("web")),
            (json!(true), web)
        );
    }
}

/// A real server. `$GLUUR_ACME_RUN` starts it, with the life of its certificates in seconds.
struct Real(std::process::Child);

impl Real {
    fn start(life: u32) -> Self {
        let run = std::env::var("GLUUR_ACME_RUN").unwrap();
        let mut c = std::process::Command::new(run);
        let real = Real(c.arg(life.to_string()).spawn().unwrap());
        let address = std::env::var("GLUUR_ACME").unwrap();
        let place = address.split('/').nth(2).unwrap().to_owned();
        common::eventually("the ACME server listens", || {
            std::net::TcpStream::connect(&place).ok()
        });
        real
    }
}

impl Drop for Real {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A device for it, and what a person types. The proof is asked for at the port of the device.
async fn device_for_real(hour: u32) -> (Test, Value) {
    let env = |n: &str| std::env::var(n).unwrap();
    let site = Site::start(Does::Silent);
    let option = site.option(hour);
    let listen = format!("127.0.0.1:{}", env("GLUUR_ACME_PORT"));
    let server = Server::with(&["--look-instead", &option, "--listen", &listen]);
    let c = server.owner().await;
    let t = Test {
        ca: Ca::start(),
        server,
        c,
        option,
        _site: site,
    };
    let mut form = t.form();
    form["address"] = json!(env("GLUUR_ACME"));
    form["root"] = json!(std::fs::read_to_string(env("GLUUR_ACME_ROOT")).unwrap());
    form["names"] = json!(["127.0.0.1"]);
    form["terms"] = json!(true);
    (t, form)
}

/// For `tools/test-acme.sh`, as the next one.
#[tokio::test]
#[ignore = "needs a real ACME server"]
async fn a_real_server_gives_a_certificate_and_a_failure_changes_nothing() {
    let real = Real::start(86400);
    let (mut t, form) = device_for_real(3_600_000).await;
    let own = t.certificate().await;

    // First without any certificate from there, then with one.
    for round in 0..2 {
        let before = (t.certificate().await, t.shown(), t.file());
        let mut wrong = form.clone();
        wrong["root"] = json!(t.ca.root());
        let mut refused = form.clone();
        refused["names"] = json!(["blocked.example"]);
        let mut elsewhere = form.clone();
        // Nothing listens there, so the proof fails.
        elsewhere["names"] = json!(["127.0.0.2"]);
        for (f, why) in [(&wrong, "root"), (&refused, "names"), (&elsewhere, "proof")] {
            assert_eq!(
                t.tries(f).await.as_deref(),
                Some(why),
                "{}",
                t.state().await
            );
            let now = (t.certificate().await, t.shown(), t.file());
            assert!(now == before, "{round} {why}");
        }
        // The second time with an account that is there already.
        let why = t.tries(&form).await;
        assert_eq!(why, None, "{}", t.state().await);
        let c = t.certificate().await;
        assert_eq!(
            (&c["acme"], &c["about"]["names"][0]),
            (&json!(true), &json!("127.0.0.1"))
        );
        assert!(c["fingerprint"] != before.0["fingerprint"] && t.shown() != before.1);
    }

    // Programs get the root only when the certificate really is from there.
    let same = std::env::var("GLUUR_ACME_SIGNS").unwrap() == "yes";
    let trust = t.trust().await;
    let root = if same {
        form["root"].clone()
    } else {
        Value::Null
    };
    assert_eq!((&trust["from"], &trust["pem"]), (&json!("acme"), &root));

    // A server that shows its root is asked for it. The other one needs the file.
    let mut find = form.clone();
    find["root"] = Value::Null;
    let (_, found) = t.send(&find).await;
    eprintln!("the root without a file: {found}");
    assert!(found["root"] == form["root"] || found["problem"]["why"] == "root");

    drop(real);
    let before = (t.certificate().await, t.shown(), t.file());
    assert_eq!(t.tries(&form).await.as_deref(), Some("network"));
    assert!((t.certificate().await, t.shown(), t.file()) == before);
    // After a restart too.
    let listen = t.server.address.to_string();
    let option = t.option.clone();
    t.server
        .restart(&["--look-instead", &option, "--listen", &listen]);
    t.c = common::other(&t.server).await;
    assert!((t.certificate().await, t.shown(), t.file()) == before);
    assert_ne!(before.0["fingerprint"], own["fingerprint"]);
}

#[tokio::test]
#[ignore = "needs a real ACME server"]
async fn a_real_server_gives_the_next_one_before_the_end() {
    let real = Real::start(45);
    let (mut t, form) = device_for_real(4000).await;
    assert_eq!(t.tries(&form).await, None, "{}", t.state().await);
    let mut last = t.certificate().await["fingerprint"].clone();
    let mut until = t.state().await["until"].as_u64();
    // Twice, and nobody does anything.
    for _ in 0..2 {
        let v = t
            .until_long("the next one", |v| v["until"].as_u64() != until)
            .await;
        let time = std::time::SystemTime::UNIX_EPOCH.elapsed().unwrap();
        assert!(time.as_secs() < until.unwrap(), "too late: {v}");
        until = v["until"].as_u64();
        let c = t.certificate().await;
        assert!(c["acme"] == true && c["fingerprint"] != last);
        last = c["fingerprint"].clone();
    }

    // The server is away when the next one is due. The old one stays, and the page says why.
    drop(real);
    let v = t.until_long("a problem", |v| !v["renewal"].is_null()).await;
    assert_eq!(
        (&v["renewal"]["why"], &v["ended"]),
        (&json!("network"), &json!(false))
    );
    assert_eq!(t.certificate().await["fingerprint"], last);
    // It is there again.
    let _real = Real::start(86400);
    let v = t
        .until_long("one after all", |v| v["until"].as_u64() != until)
        .await;
    assert_eq!((&v["renewal"], &v["ended"]), (&Value::Null, &json!(false)));
    let c = t.certificate().await;
    assert!(c["acme"] == true && c["fingerprint"] != last);
}
