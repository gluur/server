//! Runs the real program and talks to it like a browser.

#![allow(dead_code)]

use std::io::{BufRead, BufReader, Read};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Request, StatusCode};
use hyper_util::rt::TokioIo;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, SignatureScheme};
use serde_json::Value;
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

pub const PASSWORD: &str = "a good password";
pub const PROGRAM: &str = env!("CARGO_BIN_EXE_gluur");

/// A folder that is removed at the end.
pub struct Dir(pub PathBuf);

impl Dir {
    pub fn new() -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let d = std::env::temp_dir().join(format!("gluur-test-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Collects what a process prints.
#[derive(Clone, Default)]
pub struct Output(Arc<Mutex<String>>);

impl Output {
    pub fn follow(&self, from: impl Read + Send + 'static) {
        let all = self.0.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(from).lines().map_while(Result::ok) {
                let mut all = all.lock().unwrap();
                all.push_str(&line);
                all.push('\n');
            }
        });
    }

    pub fn text(&self) -> String {
        self.0.lock().unwrap().clone()
    }

    /// The rest of the last line that begins with `start`.
    pub fn wait(&self, start: &str) -> String {
        eventually(&format!("a line \"{start}\""), || {
            self.text()
                .lines()
                .rev()
                .find_map(|l| l.strip_prefix(start))
                .map(str::to_owned)
        })
    }
}

/// Tries again and again, for a while.
pub fn eventually<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(t) = f() {
            return t;
        }
        assert!(Instant::now() < end, "did not happen: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

pub struct Server {
    child: Child,
    pub dir: Dir,
    pub output: Output,
    pub address: SocketAddr,
}

impl Server {
    pub fn start() -> Self {
        let dir = Dir::new();
        let mut child = Command::new(PROGRAM)
            .args([
                "run",
                "--board",
                "sim",
                "--listen",
                "127.0.0.1:0",
                "--state",
            ])
            .arg(&dir.0)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let output = Output::default();
        output.follow(child.stdout.take().unwrap());
        output.follow(child.stderr.take().unwrap());
        let address = output.wait("web: listening on https://").parse().unwrap();
        Server {
            child,
            dir,
            output,
            address,
        }
    }

    pub fn code(&self) -> String {
        self.output.wait("Setup code: ")
    }

    /// What the simulated keyboard and mouse received.
    pub fn record(&self) -> String {
        std::fs::read_to_string(self.dir.0.join("sim/sim-input.log")).unwrap_or_default()
    }

    /// The process of a role.
    pub fn role(&self, name: &str) -> Option<u32> {
        let me = self.child.id().to_string();
        std::fs::read_dir("/proc").unwrap().flatten().find_map(|e| {
            let pid: u32 = e.file_name().to_str()?.parse().ok()?;
            let status = std::fs::read_to_string(e.path().join("status")).ok()?;
            let parent = status.lines().find_map(|l| l.strip_prefix("PPid:"))?;
            let args = std::fs::read(e.path().join("cmdline")).ok()?;
            let role = args.split(|b| *b == 0).nth(2)?;
            (parent.trim() == me && role == name.as_bytes()).then_some(pid)
        })
    }

    pub fn client(&self) -> Client {
        Client {
            address: self.address,
            cookie: None,
        }
    }

    /// A client that did the setup.
    pub async fn owner(&self) -> Client {
        let mut c = self.client();
        let (status, _) = c.setup(&self.code(), PASSWORD).await;
        assert_eq!(status, StatusCode::OK);
        c
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if std::thread::panicking() {
            eprintln!("--- output of the server ---\n{}", self.output.text());
        }
    }
}

#[derive(Clone)]
pub struct Client {
    pub address: SocketAddr,
    pub cookie: Option<String>,
}

pub type Page = WebSocketStream<TlsStream<TcpStream>>;

impl Client {
    pub fn origin(&self) -> String {
        format!("https://{}", self.address)
    }

    pub async fn connect(&self) -> TlsStream<TcpStream> {
        let tcp = TcpStream::connect(self.address).await.unwrap();
        let name = ServerName::try_from("gluur.local").unwrap();
        tokio_rustls::TlsConnector::from(trusting())
            .connect(name, tcp)
            .await
            .unwrap()
    }

    /// Sends a request exactly as given, with only the host and the cookie added.
    pub async fn send(&self, mut r: Request<Full<Bytes>>) -> hyper::Response<Bytes> {
        let (mut sender, connection) =
            hyper::client::conn::http1::handshake(TokioIo::new(self.connect().await))
                .await
                .unwrap();
        tokio::spawn(connection);
        let h = r.headers_mut();
        h.insert("host", self.address.to_string().parse().unwrap());
        if let Some(c) = &self.cookie {
            h.insert("cookie", format!("__Host-gluur={c}").parse().unwrap());
        }
        let (parts, body) = sender.send_request(r).await.unwrap().into_parts();
        let body = body.collect().await.unwrap().to_bytes();
        hyper::Response::from_parts(parts, body)
    }

    /// Calls the API as our page does, and keeps the cookie.
    pub async fn call(
        &mut self,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut r = Request::builder()
            .method(method)
            .uri(path)
            .header("origin", self.origin());
        if body.is_some() {
            r = r.header("content-type", "application/json");
        }
        let body = body.map(|b| b.to_string()).unwrap_or_default();
        let r = self.send(r.body(Full::from(body)).unwrap()).await;
        if let Some(c) = r.headers().get("set-cookie") {
            let c = c.to_str().unwrap();
            for part in ["Path=/", "Secure", "HttpOnly", "SameSite=Strict"] {
                assert!(c.split("; ").any(|p| p == part), "{c}");
            }
            let value = c
                .strip_prefix("__Host-gluur=")
                .unwrap()
                .split(';')
                .next()
                .unwrap();
            self.cookie = (!value.is_empty()).then(|| value.to_owned());
        }
        (
            r.status(),
            serde_json::from_slice(r.body()).unwrap_or(Value::Null),
        )
    }

    pub async fn setup(&mut self, code: &str, password: &str) -> (StatusCode, Value) {
        let body = serde_json::json!({ "code": code, "password": password });
        self.call("POST", "/api/setup", Some(body)).await
    }

    pub async fn login(&mut self, password: &str) -> (StatusCode, Value) {
        self.call(
            "POST",
            "/api/login",
            Some(serde_json::json!({ "password": password })),
        )
        .await
    }

    /// Opens the live connection. On failure returns the status.
    pub async fn live(&self, origin: Option<&str>) -> Result<Page, StatusCode> {
        let mut r = format!("wss://{}/api/live", self.address)
            .into_client_request()
            .unwrap();
        if let Some(o) = origin {
            r.headers_mut().insert("origin", o.parse().unwrap());
        }
        if let Some(c) = &self.cookie {
            r.headers_mut()
                .insert("cookie", format!("__Host-gluur={c}").parse().unwrap());
        }
        match tokio_tungstenite::client_async(r, self.connect().await).await {
            Ok((ws, _)) => Ok(ws),
            Err(tokio_tungstenite::tungstenite::Error::Http(r)) => Err(r.status()),
            Err(e) => panic!("{e}"),
        }
    }

    pub async fn page(&self) -> Page {
        self.live(Some(&self.origin())).await.unwrap()
    }
}

/// Accepts the certificate that the server made for itself.
fn trusting() -> Arc<ClientConfig> {
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Any(provider)))
        .with_no_client_auth();
    Arc::new(config)
}

#[derive(Debug)]
struct Any(Arc<rustls::crypto::CryptoProvider>);

impl ServerCertVerifier for Any {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        panic!("the server must use TLS 1.3")
    }
    fn verify_tls13_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        s: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(m, c, s, &self.0.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

pub fn lines(file: &Path) -> Vec<String> {
    std::fs::read_to_string(file)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}
