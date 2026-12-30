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
        let mut last = Value::Null;
        for _ in 0..600 {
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
    let all: [(&str, Change); 11] = [
        ("proof", |r| r.device = None),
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
async fn the_server_can_say_when_to_renew() {
    let mut t = Test::new(2000).await;
    t.ca.rules().window = Some((-100, -50));
    let form = t.form();
    assert_eq!(t.tries(&form).await, None);
    for _ in 0..200 {
        if t.ca.seen().issued > 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    t.ca.rules().window = Some((5000, 6000));
    let name = t.ca.seen().asked_when[0].clone();
    assert_eq!(name.split('.').count(), 2, "{name}");
    assert!(t.ca.seen().issued > 1);
}

/// For `tools/test-acme.sh`, which starts the server.
#[tokio::test]
#[ignore = "needs a real ACME server"]
async fn a_real_server_gives_a_certificate() {
    let env = |n: &str| std::env::var(n).unwrap();
    let site = Site::start(Does::Silent);
    let option = site.option(3_600_000);
    let listen = format!("127.0.0.1:{}", env("GLUUR_ACME_PORT"));
    let options = ["--look-instead", &option, "--listen", &listen];
    let server = Server::with(&options);
    let c = server.owner().await;
    let mut t = Test {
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
    // The second time with an account that is there already.
    for _ in 0..2 {
        let before = t.certificate().await["fingerprint"].clone();
        let why = t.tries(&form).await;
        assert_eq!(why, None, "{}", t.state().await);
        let c = t.certificate().await;
        assert_eq!(
            (&c["acme"], &c["about"]["names"][0]),
            (&json!(true), &json!("127.0.0.1"))
        );
        assert_ne!(c["fingerprint"], before);
    }
}
