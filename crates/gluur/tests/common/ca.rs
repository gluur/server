//! An ACME server as in the network of an owner, as far as a device can see it. It checks what the device signs and shows, and can do many
//! things wrong.

#![allow(dead_code)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD as URL;
use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair, PublicKeyData};
use ring::{digest, hmac, signature};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::{
    ClientConfig, ClientConnection, DigitallySignedStruct, ServerConfig, ServerConnection,
    SignatureScheme, StreamOwned,
};
use serde_json::{Value, json};

/// How the server behaves.
#[derive(Clone)]
pub struct Rules {
    /// Where the names lead to.
    pub device: Option<SocketAddr>,
    /// When the certificates begin and end, in seconds from now.
    pub life: (i64, i64),
    pub proof: &'static str,
    pub shows_root: bool,
    pub terms: bool,
    /// The key of the account that somebody must have here.
    pub outside: Option<&'static str>,
    /// Each number for a request is refused this often.
    pub bad_numbers: usize,
    /// Instead of an order.
    pub refuses: Option<(u16, &'static str)>,
    /// Another name than the one that the device wants.
    pub other_name: bool,
    pub elsewhere: bool,
    pub closes: bool,
    /// When to renew, in seconds from now.
    pub window: Option<(i64, i64)>,
    /// After so many seconds the device may ask again, with a refusal and with the time to renew.
    pub again: Option<u64>,
    /// After a proof that failed, everything stays open, as step-ca does it.
    pub leaves_open: bool,
    /// The question when to renew gets no answer.
    pub no_time: bool,
}

impl Default for Rules {
    fn default() -> Self {
        Rules {
            device: None,
            life: (-60, 86400),
            proof: "tls-alpn-01",
            shows_root: true,
            terms: false,
            outside: None,
            bad_numbers: 0,
            refuses: None,
            other_name: false,
            elsewhere: false,
            closes: false,
            window: None,
            again: None,
            leaves_open: false,
            no_time: false,
        }
    }
}

#[derive(Default)]
pub struct Seen {
    pub accounts: Vec<Value>,
    pub orders: usize,
    pub proofs: usize,
    pub issued: usize,
    pub asked_when: Vec<String>,
}

#[derive(Default)]
struct Order {
    names: Vec<String>,
    proved: Vec<Option<Result<(), String>>>,
    chain: Option<String>,
}

struct Work {
    url: String,
    rules: Mutex<Rules>,
    seen: Mutex<Seen>,
    orders: Mutex<Vec<Order>>,
    numbers: Mutex<Vec<String>>,
    /// The public keys of the accounts, as they came.
    keys: Mutex<Vec<Value>>,
    issuer: Issuer<'static, KeyPair>,
    root: String,
}

pub struct Ca(Arc<Work>);

#[allow(deprecated)]
fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn now() -> i64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    now.as_secs() as i64
}

/// The key in a request for a certificate: a point on P-384.
struct Point(Vec<u8>);

impl PublicKeyData for Point {
    fn der_bytes(&self) -> &[u8] {
        &self.0
    }
    fn algorithm(&self) -> &'static rcgen::SignatureAlgorithm {
        &rcgen::PKCS_ECDSA_P384_SHA384
    }
}

fn point(request: &[u8]) -> Point {
    // secp384r1, and a bit string with 97 bytes.
    let before = [0x06, 0x05, 0x2b, 0x81, 0x04, 0x00, 0x22, 0x03, 0x62, 0x00];
    let mut places = request.windows(before.len());
    let at = places.position(|w| w == before).expect("a P-384 key") + before.len();
    Point(request[at..at + 97].to_vec())
}

fn has(data: &[u8], part: &[u8]) -> bool {
    data.windows(part.len()).any(|w| w == part)
}

fn problem(status: u16, kind: &str, text: &str) -> (u16, Value, String) {
    let kind = format!("urn:ietf:params:acme:error:{kind}");
    let v = json!({ "type": kind, "detail": text });
    (status, v, String::new())
}

#[derive(Debug)]
struct Any(Mutex<Vec<u8>>);

impl ServerCertVerifier for Any {
    fn verify_server_cert(
        &self,
        cert: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        *self.0.lock().unwrap() = cert.to_vec();
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }
    fn verify_tls13_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        let p = provider();
        p.signature_verification_algorithms.supported_schemes()
    }
}

/// Connects like an ACME server, and gives the certificate that it sees for this name.
pub fn visit(device: SocketAddr, name: &str, protocol: &[u8]) -> Result<Vec<u8>, String> {
    let any = Arc::new(Any(Mutex::default()));
    let mut config = ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(any.clone())
        .with_no_client_auth();
    config.alpn_protocols = vec![protocol.to_vec()];
    let name = ServerName::try_from(name.to_owned()).map_err(|e| e.to_string())?;
    let mut tls = ClientConnection::new(Arc::new(config), name).unwrap();
    let mut tcp = TcpStream::connect(device).map_err(|e| e.to_string())?;
    tcp.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    while tls.is_handshaking() {
        tls.complete_io(&mut tcp).map_err(|e| e.to_string())?;
    }
    assert_eq!(tls.alpn_protocol(), Some(protocol));
    if protocol == b"acme-tls/1" {
        // The device says nothing, and ends the connection.
        let mut data = [0; 10];
        let said = StreamOwned::new(tls, tcp).read(&mut data);
        assert_eq!(said.map_err(|e| e.to_string()), Ok(0));
    }
    Ok(any.0.lock().unwrap().clone())
}

impl Work {
    fn number(&self) -> String {
        let mut b = [0; 12];
        random(&mut b);
        let n = URL.encode(b);
        self.numbers.lock().unwrap().push(n.clone());
        n
    }

    /// The number of the account, and what it signed.
    fn open(&self, path: &str, body: &str) -> Result<(usize, Value), (u16, Value, String)> {
        let all: Value = serde_json::from_str(body).unwrap();
        let text = |n: &str| all[n].as_str().unwrap().to_owned();
        let read = |n: &str| URL.decode(text(n)).unwrap();
        let head: Value = serde_json::from_slice(&read("protected")).unwrap();
        assert_eq!(head["alg"], "ES384");
        assert_eq!(head["url"], format!("{}{path}", self.url));
        let number = head["nonce"].as_str().unwrap();
        let mut numbers = self.numbers.lock().unwrap();
        let known = numbers.iter().position(|n| n == number);
        let known = known.map(|k| numbers.remove(k)).is_some();
        let mut rules = self.rules.lock().unwrap();
        if !known || rules.bad_numbers > 0 {
            rules.bad_numbers = rules.bad_numbers.saturating_sub(1);
            return Err(problem(400, "badNonce", "once more"));
        }
        let mut keys = self.keys.lock().unwrap();
        let account = match &head["kid"] {
            Value::Null => {
                assert_eq!(path, "/account");
                let jwk = &head["jwk"];
                keys.iter().position(|k| k == jwk).unwrap_or_else(|| {
                    keys.push(jwk.clone());
                    keys.len() - 1
                })
            }
            kid => {
                assert!(head["jwk"].is_null() && path != "/account");
                let start = format!("{}/account/", self.url);
                let n = kid.as_str().unwrap().strip_prefix(&start).unwrap();
                n.parse().unwrap()
            }
        };
        let part = |n: &str| URL.decode(keys[account][n].as_str().unwrap()).unwrap();
        let key = [vec![4], part("x"), part("y")].concat();
        let signed = format!("{}.{}", text("protected"), text("payload"));
        signature::UnparsedPublicKey::new(&signature::ECDSA_P384_SHA384_FIXED, key)
            .verify(signed.as_bytes(), &read("signature"))
            .expect("signed with the key of the account");
        let content = read("payload");
        let content = serde_json::from_slice(&content).unwrap_or(Value::Null);
        Ok((account, content))
    }

    fn account(&self, account: usize, content: Value) -> (u16, Value, String) {
        let rules = self.rules.lock().unwrap().clone();
        if rules.terms && content["termsOfServiceAgreed"] != true {
            return problem(403, "userActionRequired", "agree first");
        }
        if let Some(key) = rules.outside {
            let b = &content["externalAccountBinding"];
            let text = |n: &str| b[n].as_str().unwrap_or_default().to_owned();
            let key = hmac::Key::new(hmac::HMAC_SHA256, &URL.decode(key).unwrap());
            let signed = format!("{}.{}", text("protected"), text("payload"));
            let sum = URL.decode(text("signature")).unwrap();
            if hmac::verify(&key, signed.as_bytes(), &sum).is_err() {
                return problem(403, "unauthorized", "the wrong key");
            }
        }
        self.seen.lock().unwrap().accounts.push(content);
        let place = format!("{}/account/{account}", self.url);
        (201, json!({ "status": "valid" }), place)
    }

    fn order(&self, content: &Value) -> (u16, Value, String) {
        self.seen.lock().unwrap().orders += 1;
        if let Some((status, kind)) = self.rules.lock().unwrap().refuses {
            return problem(status, kind, "not <b>here</b>\nnever");
        }
        let names = content["identifiers"].as_array().unwrap().iter().map(|i| {
            let name = i["value"].as_str().unwrap().to_owned();
            let is_ip = name.parse::<std::net::IpAddr>().is_ok();
            assert_eq!(i["type"], if is_ip { "ip" } else { "dns" });
            name
        });
        let names: Vec<_> = names.collect();
        let mut orders = self.orders.lock().unwrap();
        orders.push(Order {
            proved: vec![None; names.len()],
            names,
            chain: None,
        });
        let n = orders.len() - 1;
        let v = self.show(n, &orders[n]);
        (201, v, format!("{}/order/{n}", self.url))
    }

    fn show(&self, n: usize, o: &Order) -> Value {
        let url = &self.url;
        let status = if o.chain.is_some() {
            "valid"
        } else if o.proved.iter().any(|p| matches!(p, Some(Err(_)))) {
            "invalid"
        } else if o.proved.contains(&Some(Ok(()))) && !o.proved.contains(&None) {
            "ready"
        } else {
            "pending"
        };
        let proofs = (0..o.names.len()).map(|i| format!("{url}/proof/{n}/{i}"));
        let site = match self.rules.lock().unwrap().elsewhere {
            true => "https://evil.example",
            false => url,
        };
        json!({
            "status": status,
            "authorizations": proofs.collect::<Vec<_>>(),
            "finalize": format!("{site}/finalize/{n}"),
            "certificate": format!("{url}/certificate/{n}"),
        })
    }

    /// Looks at the device: RFC 8737, 3.
    fn look(&self, name: &str, account: usize) -> Result<(), String> {
        self.seen.lock().unwrap().proofs += 1;
        let device = self.rules.lock().unwrap().device.ok_or("no such name")?;
        let key = &self.keys.lock().unwrap()[account];
        let text = format!(
            "{{\"crv\":{},\"kty\":{},\"x\":{},\"y\":{}}}",
            key["crv"], key["kty"], key["x"], key["y"]
        );
        let print = URL.encode(digest::digest(&digest::SHA256, text.as_bytes()));
        let sum = digest::digest(&digest::SHA256, format!("token-1_x.{print}").as_bytes());
        let hello = match name.parse::<std::net::Ipv4Addr>() {
            Ok(a) => {
                let [a, b, c, d] = a.octets();
                format!("{d}.{c}.{b}.{a}.in-addr.arpa")
            }
            Err(_) => name.to_owned(),
        };
        let cert = visit(device, &hello, b"acme-tls/1")?;
        // id-pe-acmeIdentifier, critical, and the sum as an octet string in one.
        let mark = [0x06, 0x08, 0x2b, 6, 1, 5, 5, 7, 1, 0x1f, 1, 1, 0xff];
        let sum = [&[0x04, 0x22, 0x04, 0x20], sum.as_ref()].concat();
        assert!(has(&cert, &mark) && has(&cert, &sum), "the proof is right");
        Ok(())
    }

    fn issue(&self, n: usize, request: &[u8]) {
        let rules = self.rules.lock().unwrap().clone();
        let mut orders = self.orders.lock().unwrap();
        let names = match rules.other_name {
            true => vec!["other.example.org".to_owned()],
            false => orders[n].names.clone(),
        };
        let mut params = CertificateParams::new(names).unwrap();
        let start = rcgen::date_time_ymd(1970, 1, 1);
        let at = |s: i64| start + Duration::from_secs((now() + s) as u64);
        (params.not_before, params.not_after) = (at(rules.life.0), at(rules.life.1));
        params.use_authority_key_identifier_extension = true;
        let cert = params.signed_by(&point(request), &self.issuer).unwrap();
        // The root is not needed, but some servers send it.
        orders[n].chain = Some(cert.pem() + &self.root);
        self.seen.lock().unwrap().issued += 1;
    }

    fn answer(&self, path: &str, body: &str) -> (u16, Value, String) {
        let (account, content) = match self.open(path, body) {
            Ok(o) => o,
            Err(p) => return p,
        };
        let parts: Vec<&str> = path[1..].split('/').collect();
        let number = |i: usize| parts[i].parse::<usize>().unwrap();
        let ok = |v| (200, v, String::new());
        match parts[0] {
            "account" => self.account(account, content),
            "order" if parts.len() == 1 => self.order(&content),
            "order" => ok(self.show(number(1), &self.orders.lock().unwrap()[number(1)])),
            "proof" => {
                let (n, i) = (number(1), number(2));
                let o = &self.orders.lock().unwrap()[n];
                let (kind, open) = {
                    let rules = self.rules.lock().unwrap();
                    (rules.proof, rules.leaves_open)
                };
                let url = format!("{}/try/{n}/{i}", self.url);
                let (status, error) = match &o.proved[i] {
                    None => ("pending", Value::Null),
                    Some(Ok(())) => ("valid", Value::Null),
                    Some(Err(e)) => {
                        let kind = "urn:ietf:params:acme:error:connection";
                        let status = if open { "pending" } else { "invalid" };
                        (status, json!({ "type": kind, "detail": e }))
                    }
                };
                ok(json!({
                    "status": status,
                    "identifier": { "type": "dns", "value": o.names[i] },
                    "challenges": [
                        { "type": "http-01", "url": "x", "token": "y" },
                        { "type": kind, "url": url, "token": "token-1_x", "status": status, "error": error },
                    ],
                }))
            }
            "try" => {
                let (n, i) = (number(1), number(2));
                assert_eq!(content, json!({}));
                let name = self.orders.lock().unwrap()[n].names[i].clone();
                let result = self.look(&name, account);
                self.orders.lock().unwrap()[n].proved[i] = Some(result);
                ok(json!({ "status": "processing" }))
            }
            "finalize" => {
                let request = URL.decode(content["csr"].as_str().unwrap()).unwrap();
                self.issue(number(1), &request);
                ok(self.show(number(1), &self.orders.lock().unwrap()[number(1)]))
            }
            "certificate" => {
                let o = &self.orders.lock().unwrap()[number(1)];
                ok(json!(o.chain.clone().unwrap()))
            }
            _ => problem(404, "malformed", "what?"),
        }
    }

    fn serve(&self, link: TcpStream, config: Arc<ServerConfig>) {
        link.set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        let tls = StreamOwned::new(ServerConnection::new(config).unwrap(), link);
        let mut tls = BufReader::new(tls);
        loop {
            let mut head = String::new();
            while !head.ends_with("\r\n\r\n") {
                if !matches!(tls.read_line(&mut head), Ok(1..)) {
                    return;
                }
            }
            let mut words = head.split(' ');
            let (method, path) = (words.next().unwrap(), words.next().unwrap().to_owned());
            let length = head
                .lines()
                .find_map(|l| l.strip_prefix("Content-Length: "))
                .map_or(0, |l| l.parse().unwrap());
            let mut body = vec![0; length];
            tls.read_exact(&mut body).unwrap();
            let body = String::from_utf8(body).unwrap();
            let rules = self.rules.lock().unwrap().clone();
            let (status, v, place) = match (method, path.as_str()) {
                ("GET", "/roots.pem") if rules.shows_root => (200, json!(self.root), String::new()),
                ("GET", "/directory") => {
                    let url = |n: &str| format!("{}/{n}", self.url);
                    let mut v = json!({
                        "newNonce": url("number"), "newAccount": url("account"), "newOrder": url("order"), "meta": {},
                    });
                    if rules.terms {
                        v["meta"]["termsOfService"] = json!("https://ca.example/terms");
                    }
                    if rules.outside.is_some() {
                        v["meta"]["externalAccountRequired"] = json!(true);
                    }
                    if rules.window.is_some() {
                        v["renewalInfo"] = json!(url("when"));
                    }
                    (200, v, String::new())
                }
                ("GET", p) if p.starts_with("/when/") && rules.no_time => {
                    self.seen.lock().unwrap().asked_when.push(String::new());
                    problem(503, "serverInternal", "not now")
                }
                ("GET", p) if p.starts_with("/when/") => {
                    let name = p["/when/".len()..].to_owned();
                    self.seen.lock().unwrap().asked_when.push(name);
                    let (from, until) = rules.window.unwrap();
                    let day = rcgen::date_time_ymd(1970, 1, 1);
                    let text = |s: i64| {
                        let t = day + Duration::from_secs((now() + s) as u64);
                        let (h, m, s) = t.to_hms();
                        format!("{}T{h:02}:{m:02}:{s:02}Z", t.date())
                    };
                    let v =
                        json!({ "suggestedWindow": { "start": text(from), "end": text(until) } });
                    (200, v, String::new())
                }
                ("HEAD", "/number") => (200, Value::Null, String::new()),
                ("POST", _) => self.answer(&path, &body),
                _ => problem(404, "malformed", "what?"),
            };
            let text = match v {
                Value::Null => String::new(),
                Value::String(pem) => pem,
                v => v.to_string(),
            };
            let mut answer = format!(
                "HTTP/1.1 {status} X\r\nReplay-Nonce: {}\r\nContent-Length: {}\r\n",
                self.number(),
                text.len()
            );
            if !place.is_empty() {
                answer += &format!("Location: {place}\r\n");
            }
            let again = rules.again.or((status == 429).then_some(7200));
            if let Some(s) = again.filter(|_| status >= 400 || path.starts_with("/when/")) {
                answer += &format!("Retry-After: {s}\r\n");
            }
            if rules.closes {
                answer += "Connection: close\r\n";
            }
            let whole = format!("{answer}\r\n{text}");
            if tls.get_mut().write_all(whole.as_bytes()).is_err() || rules.closes {
                return;
            }
        }
    }
}

fn random(b: &mut [u8]) {
    use ring::rand::SecureRandom;
    ring::rand::SystemRandom::new().fill(b).unwrap();
}

impl Ca {
    pub fn start() -> Self {
        let key = KeyPair::generate().unwrap();
        let mut params = CertificateParams::new(vec![]).unwrap();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, "A root for tests");
        let root = params.self_signed(&key).unwrap().pem();
        let issuer = Issuer::new(params, key);

        let own = KeyPair::generate().unwrap();
        let mut params = CertificateParams::new(vec!["127.0.0.1".to_owned()]).unwrap();
        // The name above is no answer to who signs whom.
        params.distinguished_name = rcgen::DistinguishedName::new();
        let cert = params.signed_by(&own, &issuer).unwrap().der().clone();
        let own = PrivateKeyDer::try_from(own.serialize_der()).unwrap();
        let config = ServerConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert], own)
            .unwrap();
        let config = Arc::new(config);
        let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
        let work = Arc::new(Work {
            url: format!("https://{}", tcp.local_addr().unwrap()),
            rules: Mutex::default(),
            seen: Mutex::default(),
            orders: Mutex::default(),
            numbers: Mutex::default(),
            keys: Mutex::default(),
            issuer,
            root,
        });
        let w = work.clone();
        std::thread::spawn(move || {
            for link in tcp.incoming() {
                let (w, config) = (w.clone(), config.clone());
                std::thread::spawn(move || w.serve(link.unwrap(), config));
            }
        });
        Ca(work)
    }

    pub fn address(&self) -> String {
        format!("{}/directory", self.0.url)
    }

    pub fn root(&self) -> &str {
        &self.0.root
    }

    pub fn rules(&self) -> MutexGuard<'_, Rules> {
        self.0.rules.lock().unwrap()
    }

    pub fn seen(&self) -> MutexGuard<'_, Seen> {
        self.0.seen.lock().unwrap()
    }
}
