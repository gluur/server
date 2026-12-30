//! Talks to a Gluur server like a browser. Only for tests: it accepts every certificate and panics when anything is wrong.

mod watch;
pub mod weak;

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Request, StatusCode};
use hyper_util::rt::TokioIo;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, SignatureScheme};
use serde_json::Value;
use tokio::net::{TcpSocket, TcpStream};
use tokio_rustls::client::TlsStream;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

pub use watch::{
    Pictures, Way, direct, direct_slowly, heard, parts, text, watch, watch_slowly, watch_through,
    watch_without_room,
};

#[derive(Clone)]
pub struct Client {
    pub address: SocketAddr,
    pub cookie: Option<String>,
}

pub type Tls = TlsStream<TcpStream>;
pub type Page = WebSocketStream<Tls>;

impl Client {
    pub fn origin(&self) -> String {
        format!("https://{}", self.address)
    }

    pub async fn connect(&self) -> Tls {
        self.try_connect().await.unwrap()
    }

    /// The server may refuse when there are too many.
    pub async fn try_connect(&self) -> std::io::Result<Tls> {
        self.over(TcpStream::connect(self.address).await?).await
    }

    /// From this address of this computer.
    pub async fn connect_from(&self, from: IpAddr) -> std::io::Result<Tls> {
        let socket = TcpSocket::new_v4()?;
        socket.bind((from, 0).into())?;
        self.over(socket.connect(self.address).await?).await
    }

    async fn over(&self, tcp: TcpStream) -> std::io::Result<Tls> {
        let name = ServerName::try_from("gluur.local").unwrap();
        let tls = tokio_rustls::TlsConnector::from(trusting());
        tls.connect(name, tcp).await
    }

    /// Sends a request exactly as given, with only the cookie added, and the host if there is none.
    pub async fn send(&self, mut r: Request<Full<Bytes>>) -> hyper::Response<Bytes> {
        let (mut sender, connection) =
            hyper::client::conn::http1::handshake(TokioIo::new(self.connect().await))
                .await
                .unwrap();
        tokio::spawn(connection);
        let h = r.headers_mut();
        if !h.contains_key("host") {
            h.insert("host", self.address.to_string().parse().unwrap());
        }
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

    /// Sends a part of an image that begins at `at`.
    pub async fn part(&self, path: &str, at: usize, data: Vec<u8>) -> (StatusCode, Value) {
        let r = Request::builder()
            .method("PUT")
            .uri(path)
            .header("origin", self.origin())
            .header("upload-offset", at.to_string());
        let r = self.send(r.body(Full::from(data)).unwrap()).await;
        let body = serde_json::from_slice(r.body()).unwrap_or(Value::Null);
        (r.status(), body)
    }

    pub async fn setup(&mut self, password: &str) -> (StatusCode, Value) {
        let body = serde_json::json!({ "password": password });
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

    pub async fn login_as(&mut self, name: &str, password: &str) -> (StatusCode, Value) {
        let body = serde_json::json!({ "name": name, "password": password });
        self.call("POST", "/api/login", Some(body)).await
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
