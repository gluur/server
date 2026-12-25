//! HTTPS connections, the page and the API.

use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{DefaultBodyLimit, FromRequestParts, Path, Request, State, WebSocketUpgrade};
use axum::http::header::{self, HeaderMap, HeaderName, HeaderValue};
use axum::http::request::Parts;
use axum::http::{Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio::time::{sleep, timeout};
use tokio_rustls::TlsAcceptor;

use crate::auth::{Denied, SessionInfo, SignedIn};
use crate::{App, files, live};

/// Open connections, over all browsers.
const CONNECTIONS: usize = 64;
const HANDSHAKE: Duration = Duration::from_secs(10);
const HEADERS: Duration = Duration::from_secs(10);
/// The largest request body. Uploads will get their own rule.
const BODY: usize = 4 * 1024;
/// The prefix makes browsers accept it only over HTTPS and only from this exact host.
const COOKIE: &str = "__Host-gluur";

/// Between which addresses a request travels.
#[derive(Clone, Copy)]
pub struct Ends {
    remote: SocketAddr,
    local: SocketAddr,
}

/// An answer that is not a success. The page has the words for it.
pub struct Refusal(StatusCode, &'static str, Option<u64>);

impl IntoResponse for Refusal {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1, "seconds": self.2 }))).into_response()
    }
}

impl From<Denied> for Refusal {
    fn from(d: Denied) -> Self {
        match d {
            Denied::Wrong => Refusal(StatusCode::FORBIDDEN, "wrong", None),
            // Round up, so that the next try is not too early.
            Denied::Wait(t) => {
                Refusal(StatusCode::TOO_MANY_REQUESTS, "wait", Some(t.as_secs() + 1))
            }
            Denied::Busy => Refusal(StatusCode::SERVICE_UNAVAILABLE, "busy", None),
            Denied::Unfit => Refusal(StatusCode::UNPROCESSABLE_ENTITY, "unfit", None),
            Denied::State => Refusal(StatusCode::CONFLICT, "state", None),
            Denied::Storage => Refusal(StatusCode::INTERNAL_SERVER_ERROR, "storage", None),
        }
    }
}

fn cookie(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|c| c.trim().strip_prefix(COOKIE)?.strip_prefix('='))
}

impl FromRequestParts<Arc<App>> for SignedIn {
    type Rejection = Refusal;

    async fn from_request_parts(parts: &mut Parts, app: &Arc<App>) -> Result<Self, Refusal> {
        cookie(&parts.headers)
            .and_then(|c| app.auth.session(c))
            .ok_or(Refusal(StatusCode::UNAUTHORIZED, "login", None))
    }
}

impl<S: Sync> FromRequestParts<S> for Ends {
    type Rejection = StatusCode;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, StatusCode> {
        parts
            .extensions
            .get::<Ends>()
            .copied()
            .ok_or(StatusCode::INTERNAL_SERVER_ERROR)
    }
}

/// The name of the browser, for the list of sessions.
struct Browser(String);

impl<S: Sync> FromRequestParts<S> for Browser {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        let name = parts
            .headers
            .get(header::USER_AGENT)
            .and_then(|v| v.to_str().ok());
        Ok(Browser(name.unwrap_or_default().to_owned()))
    }
}

/// Whether the request comes from our own page. Browsers always send `Origin` with these requests, and a page cannot change it.
fn from_our_page(headers: &HeaderMap) -> bool {
    let get = |name: HeaderName| {
        let mut all = headers.get_all(name).iter();
        match (all.next(), all.next()) {
            (Some(v), None) => v.to_str().ok(),
            _ => None,
        }
    };
    let (Some(origin), Some(host)) = (get(header::ORIGIN), get(header::HOST)) else {
        return false;
    };
    let site = headers.get("sec-fetch-site");
    origin
        .strip_prefix("https://")
        .is_some_and(|o| o.eq_ignore_ascii_case(host))
        && site.is_none_or(|s| s == "same-origin")
}

/// Checks and headers for every request.
async fn guard(request: Request, next: Next) -> Response {
    let changes =
        request.method() != Method::GET || request.headers().contains_key(header::UPGRADE);
    let mut response = if changes && !from_our_page(request.headers()) {
        Refusal(StatusCode::FORBIDDEN, "origin", None).into_response()
    } else {
        next.run(request).await
    };
    let h = response.headers_mut();
    for (name, value) in [
        (
            header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; connect-src 'self'; \
             base-uri 'none'; form-action 'none'; frame-ancestors 'none'; require-trusted-types-for 'script'; \
             trusted-types 'none'",
        ),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::X_FRAME_OPTIONS, "DENY"),
        (header::REFERRER_POLICY, "no-referrer"),
        (
            HeaderName::from_static("cross-origin-opener-policy"),
            "same-origin",
        ),
        (
            HeaderName::from_static("cross-origin-resource-policy"),
            "same-origin",
        ),
        (
            HeaderName::from_static("permissions-policy"),
            "camera=(), microphone=(), geolocation=(), payment=(), usb=(), serial=(), display-capture=()",
        ),
    ] {
        h.insert(name, HeaderValue::from_static(value));
    }
    h.entry(header::CACHE_CONTROL)
        .or_insert(HeaderValue::from_static("no-store"));
    response
}

struct Asset {
    path: &'static str,
    kind: &'static str,
    data: &'static [u8],
}

macro_rules! assets {
    ($($path:literal $file:literal $kind:literal,)*) => {
        &[$(Asset { path: $path, kind: $kind, data: include_bytes!(concat!("../../../page/", $file)) },)*]
    };
}

const HTML: &str = "text/html; charset=utf-8";
const ASSETS: &[Asset] = assets! {
    "/" "index.html" "text/html; charset=utf-8",
    "/style.css" "style.css" "text/css; charset=utf-8",
    "/app.js" "app.js" "text/javascript; charset=utf-8",
    "/api.js" "api.js" "text/javascript; charset=utf-8",
    "/live.js" "live.js" "text/javascript; charset=utf-8",
    "/input.js" "input.js" "text/javascript; charset=utf-8",
    "/keys.js" "keys.js" "text/javascript; charset=utf-8",
    "/icon.svg" "icon.svg" "image/svg+xml",
    "/wordmark.svg" "wordmark.svg" "image/svg+xml",
};

fn asset(a: &'static Asset, tag: &HeaderValue, headers: &HeaderMap) -> Response {
    let same = headers.get(header::IF_NONE_MATCH) == Some(tag);
    let mut r = if same {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        ([(header::CONTENT_TYPE, a.kind)], a.data).into_response()
    };
    r.headers_mut().insert(header::ETAG, tag.clone());
    // Keep it, but ask each time, so that a new version shows at once.
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    r
}

pub fn router(app: Arc<App>) -> Router {
    let mut r = Router::new()
        .route("/api/state", get(state))
        .route("/api/setup", post(setup))
        .route("/api/login", post(login))
        .route("/api/logout", post(logout))
        .route("/api/password", post(password))
        .route("/api/sessions", get(sessions))
        .route("/api/sessions/{id}", delete(end_session))
        .route("/api/live", get(live_connection));
    for a in ASSETS {
        let tag = format!("\"{}\"", files::hex(&Sha256::digest(a.data)[..8]));
        let tag = HeaderValue::try_from(tag).expect("a quoted number");
        r = r.route(
            a.path,
            get(move |h: HeaderMap| async move { asset(a, &tag, &h) }),
        );
    }
    r.fallback(async || {
        (
            StatusCode::NOT_FOUND,
            [(header::CONTENT_TYPE, HTML)],
            "Not found",
        )
    })
    .layer(DefaultBodyLimit::max(BODY))
    .layer(middleware::from_fn(guard))
    .with_state(app)
}

async fn state(State(app): State<Arc<App>>, who: Result<SignedIn, Refusal>) -> Response {
    Json(json!({ "setup": app.auth.needs_setup(), "signedIn": who.is_ok() })).into_response()
}

fn with_cookie(value: &str, keep: bool) -> Response {
    let age = if keep { "" } else { "; Max-Age=0" };
    let c = format!("{COOKIE}={value}; Path=/; Secure; HttpOnly; SameSite=Strict{age}");
    (StatusCode::OK, [(header::SET_COOKIE, c)], Json(json!({}))).into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Setup {
    code: String,
    password: String,
}

async fn setup(
    State(app): State<Arc<App>>,
    ends: Ends,
    Browser(browser): Browser,
    Json(b): Json<Setup>,
) -> Result<Response, Refusal> {
    let c = app
        .auth
        .setup(ends.remote.ip(), &browser, &b.code, b.password)
        .await?;
    app.hide_code();
    crate::log("the setup is done");
    Ok(with_cookie(&c, true))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Login {
    password: String,
}

async fn login(
    State(app): State<Arc<App>>,
    ends: Ends,
    Browser(browser): Browser,
    Json(b): Json<Login>,
) -> Result<Response, Refusal> {
    let ip = ends.remote.ip().to_canonical();
    match app.auth.login(ip, &browser, b.password).await {
        Ok(c) => {
            crate::log(&format!("login from {ip}"));
            Ok(with_cookie(&c, true))
        }
        Err(d) => {
            if d == Denied::Wrong {
                crate::log(&format!("wrong password from {ip}"));
            }
            Err(d.into())
        }
    }
}

async fn logout(State(app): State<Arc<App>>, who: SignedIn) -> Response {
    app.auth.end(&who.id);
    with_cookie("", false)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewPassword {
    old: String,
    new: String,
}

async fn password(
    State(app): State<Arc<App>>,
    _: SignedIn,
    ends: Ends,
    Browser(browser): Browser,
    Json(b): Json<NewPassword>,
) -> Result<Response, Refusal> {
    let c = app
        .auth
        .change_password(ends.remote.ip(), &browser, b.old, b.new)
        .await?;
    crate::log("the password was changed; all other sessions ended");
    Ok(with_cookie(&c, true))
}

async fn sessions(State(app): State<Arc<App>>, who: SignedIn) -> Json<Vec<SessionInfo>> {
    Json(app.auth.list(&who.id))
}

async fn end_session(
    State(app): State<Arc<App>>,
    _: SignedIn,
    Path(id): Path<String>,
) -> Result<Response, Refusal> {
    if app.auth.end(&id) {
        Ok(Json(json!({})).into_response())
    } else {
        Err(Refusal(StatusCode::NOT_FOUND, "gone", None))
    }
}

async fn live_connection(
    State(app): State<Arc<App>>,
    who: SignedIn,
    ends: Ends,
    ws: WebSocketUpgrade,
) -> Response {
    ws.max_message_size(live::MESSAGE_MAX)
        .max_frame_size(live::MESSAGE_MAX)
        .on_upgrade(move |socket| {
            live::run(
                app,
                who,
                ends.remote.ip().to_canonical(),
                ends.local,
                socket,
            )
        })
}

/// Bytes of one connection that the kernel takes before the network has room for them.
const UNSENT: u32 = 32 * 1024;

/// Accepts connections for ever.
pub async fn serve(listener: TcpListener, tls: TlsAcceptor, router: Router) -> io::Result<()> {
    let places = Arc::new(Semaphore::new(CONNECTIONS));
    loop {
        let place = places
            .clone()
            .acquire_owned()
            .await
            .map_err(io::Error::other)?;
        let (socket, remote) = match listener.accept().await {
            Ok(c) => c,
            Err(_) => {
                // Out of files or memory: wait a little instead of trying as fast as we can.
                sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let (tls, router) = (tls.clone(), router.clone());
        tokio::spawn(async move {
            let _place = place;
            connection(socket, remote, tls, router).await;
        });
    }
}

async fn connection(socket: TcpStream, remote: SocketAddr, tls: TlsAcceptor, router: Router) {
    let Ok(local) = socket.local_addr() else {
        return;
    };
    let _ = socket.set_nodelay(true);
    // Data for a slow page waits with us, where old pictures can still be thrown away, and not in the kernel.
    let _ = socket2::SockRef::from(&socket).set_tcp_notsent_lowat(UNSENT);
    let Ok(Ok(stream)) = timeout(HANDSHAKE, tls.accept(socket)).await else {
        return;
    };
    let ends = Ends { remote, local };
    let service = router.layer(axum::Extension(ends));
    let _ = hyper::server::conn::http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(HEADERS)
        .max_buf_size(16 * 1024)
        .serve_connection(TokioIo::new(stream), TowerToHyperService::new(service))
        .with_upgrades()
        .await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(list: &[(&'static str, &'static str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in list {
            h.append(*k, HeaderValue::from_static(v));
        }
        h
    }

    #[test]
    fn only_our_own_page_may_change_things() {
        let host = ("host", "kvm.local:8443");
        assert!(from_our_page(&headers(&[
            host,
            ("origin", "https://kvm.local:8443")
        ])));
        assert!(from_our_page(&headers(&[
            host,
            ("origin", "https://kvm.local:8443"),
            ("sec-fetch-site", "same-origin")
        ])));
        for bad in [
            &[host][..],
            &[("origin", "https://kvm.local:8443")],
            &[host, ("origin", "null")],
            &[host, ("origin", "http://kvm.local:8443")],
            &[host, ("origin", "https://kvm.local")],
            &[host, ("origin", "https://kvm.local:8443.evil.example")],
            &[host, ("origin", "https://evil.example")],
            &[
                host,
                ("origin", "https://kvm.local:8443"),
                ("sec-fetch-site", "cross-site"),
            ],
            &[
                host,
                ("origin", "https://kvm.local:8443"),
                ("origin", "https://evil.example"),
            ],
        ] {
            assert!(!from_our_page(&headers(bad)), "{bad:?}");
        }
    }

    #[test]
    fn the_cookie_is_found_among_others() {
        assert_eq!(
            cookie(&headers(&[("cookie", "a=b; __Host-gluur=12; c=d")])),
            Some("12")
        );
        assert_eq!(
            cookie(&headers(&[
                ("cookie", "a=b"),
                ("cookie", "__Host-gluur=12")
            ])),
            Some("12")
        );
        assert_eq!(
            cookie(&headers(&[("cookie", "x__Host-gluur=12; __Host-gluur2=3")])),
            None
        );
    }
}
