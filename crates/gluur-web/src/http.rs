//! HTTPS connections, the page and the API.

use std::future::poll_fn;
use std::io;
use std::net::SocketAddr;
use std::pin::pin;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{DefaultBodyLimit, FromRequestParts, Path, Request, State, WebSocketUpgrade};
use axum::http::header::{self, HeaderMap, HeaderName, HeaderValue};
use axum::http::request::Parts;
use axum::http::{Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use futures_util::StreamExt;
use gluur_core::net::{FromNet, Refused, ToNet};
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio::task::yield_now;
use tokio::time::{sleep, timeout};
use tokio_rustls::TlsAcceptor;

use crate::auth::{Denied, PasskeyInfo, SessionInfo, SignedIn};
use crate::cert::{self, Certificate};
use crate::media::{NewImage, Problem, Received};
use crate::network;
use crate::passkey::{Answer, New, Site};
use crate::update::Failed;
use crate::{App, files, live};

/// Open connections, over all browsers.
const CONNECTIONS: usize = 64;
const HANDSHAKE: Duration = Duration::from_secs(10);
const HEADERS: Duration = Duration::from_secs(10);
/// The largest request body, except for parts of images.
const BODY: usize = 4 * 1024;
/// The largest part of an image in one request. Between two of them the login is checked again.
const PART: usize = 8 * 1024 * 1024;
/// An upload from which nothing comes for so long is over. It can go on later.
const QUIET: Duration = Duration::from_secs(20);
/// Bytes that are written at once.
const WRITE: usize = 256 * 1024;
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

impl From<Problem> for Refusal {
    fn from(p: Problem) -> Self {
        let (code, word) = match p {
            Problem::Name => (StatusCode::UNPROCESSABLE_ENTITY, "name"),
            Problem::Size => (StatusCode::PAYLOAD_TOO_LARGE, "size"),
            Problem::Many => (StatusCode::CONFLICT, "many"),
            Problem::Exists => (StatusCode::CONFLICT, "exists"),
            Problem::Other => (StatusCode::CONFLICT, "different"),
            Problem::Place => (StatusCode::CONFLICT, "place"),
            Problem::Inserted => (StatusCode::CONFLICT, "inserted"),
            Problem::Busy => (StatusCode::CONFLICT, "uploading"),
            Problem::Gone => (StatusCode::NOT_FOUND, "gone"),
            Problem::Full => (StatusCode::INSUFFICIENT_STORAGE, "full"),
            Problem::Missing => (StatusCode::SERVICE_UNAVAILABLE, "missing"),
            Problem::Storage => (StatusCode::INTERNAL_SERVER_ERROR, "storage"),
        };
        Refusal(code, word, None)
    }
}

impl From<Failed> for Refusal {
    fn from(f: Failed) -> Self {
        use gluur_update::package::Problem as P;
        let word = match f {
            Failed::Busy => return Denied::Busy.into(),
            Failed::Never => "no-updates",
            Failed::Problem(p) => match p {
                P::Form => "form",
                P::Signature => "signature",
                P::Board => "board",
                P::Old => "old",
                P::Damaged => "damaged",
                P::Cut => "cut",
                P::Full => "no-room",
                P::Storage => return Denied::Storage.into(),
            },
        };
        Refusal(StatusCode::CONFLICT, word, None)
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
            Denied::Name => Refusal(StatusCode::CONFLICT, "address", None),
            Denied::Many => Refusal(StatusCode::CONFLICT, "passkeys", None),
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

/// The name in the address bar. `guard` has checked that a page that changes something has the same one.
fn site(headers: &HeaderMap) -> Option<Site> {
    Site::new(headers.get(header::HOST)?.to_str().ok()?)
}

impl<S: Sync> FromRequestParts<S> for Site {
    type Rejection = Refusal;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Refusal> {
        site(&parts.headers).ok_or(Denied::Name.into())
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
    "/dom.js" "dom.js" "text/javascript; charset=utf-8",
    "/drive.js" "drive.js" "text/javascript; charset=utf-8",
    "/live.js" "live.js" "text/javascript; charset=utf-8",
    "/input.js" "input.js" "text/javascript; charset=utf-8",
    "/keys.js" "keys.js" "text/javascript; charset=utf-8",
    "/network.js" "network.js" "text/javascript; charset=utf-8",
    "/passkeys.js" "passkeys.js" "text/javascript; charset=utf-8",
    "/update.js" "update.js" "text/javascript; charset=utf-8",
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
        .route("/api/passkeys", get(passkeys).post(add_passkey))
        .route("/api/passkeys/new", post(new_passkey))
        .route("/api/passkeys/{id}", delete(remove_passkey))
        .route("/api/passkey-login", post(passkey_login))
        .route("/api/passkey-login/new", post(passkey_question))
        .route(
            "/api/certificate",
            get(certificate)
                .post(new_certificate)
                .layer(DefaultBodyLimit::max(2 * cert::SIZE)),
        )
        .route("/api/certificate/reset", post(reset_certificate))
        .route("/api/update", get(version).put(update))
        .route("/api/update/permit", post(update_permit))
        .route("/api/update/back", post(go_back))
        .route("/api/network", get(show_network).post(new_network))
        .route("/api/network/scan", post(scan_network))
        .route("/api/network/keep", post(keep_network))
        .route("/api/images", get(images).post(new_image))
        .route("/api/images/{name}", put(image_part).delete(delete_image))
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

async fn state(
    State(app): State<Arc<App>>,
    who: Result<SignedIn, Refusal>,
    site: Result<Site, Refusal>,
) -> Response {
    let state = json!({
        "setup": app.auth.needs_setup(),
        "signedIn": who.is_ok(),
        "passkeys": site.is_ok_and(|s| app.auth.has_passkeys(&s)),
    });
    Json(state).into_response()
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

async fn passkeys(State(app): State<Arc<App>>, _: SignedIn) -> Json<Vec<PasskeyInfo>> {
    Json(app.auth.passkeys())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Password {
    password: String,
}

async fn new_passkey(
    State(app): State<Arc<App>>,
    who: SignedIn,
    _: Site,
    ends: Ends,
    Json(b): Json<Password>,
) -> Result<Response, Refusal> {
    let ip = ends.remote.ip();
    let question = app.auth.new_passkey(ip, b.password, &who.id).await?;
    Ok(Json(json!({ "question": question })).into_response())
}

async fn add_passkey(
    State(app): State<Arc<App>>,
    who: SignedIn,
    site: Site,
    Json(b): Json<New>,
) -> Result<Response, Refusal> {
    app.auth.add_passkey(&b, &who.id, &site)?;
    crate::log(&format!("a new passkey for {}", site.name));
    Ok(Json(json!({})).into_response())
}

async fn remove_passkey(
    State(app): State<Arc<App>>,
    _: SignedIn,
    Path(id): Path<String>,
) -> Result<Response, Refusal> {
    if !app.auth.remove_passkey(&id)? {
        return Err(Refusal(StatusCode::NOT_FOUND, "gone", None));
    }
    crate::log("a passkey was removed");
    Ok(Json(json!({})).into_response())
}

async fn passkey_question(State(app): State<Arc<App>>, _: Site) -> Response {
    Json(json!({ "question": app.auth.passkey_question() })).into_response()
}

async fn passkey_login(
    State(app): State<Arc<App>>,
    site: Site,
    ends: Ends,
    Browser(browser): Browser,
    Json(b): Json<Answer>,
) -> Result<Response, Refusal> {
    let ip = ends.remote.ip().to_canonical();
    let result = app.auth.passkey_login(ip, &browser, &b, &site);
    let what = match &result {
        Ok(_) => "login with a passkey",
        Err(_) => "refused a passkey",
    };
    crate::log(&format!("{what} from {ip}"));
    Ok(with_cookie(&result?, true))
}

async fn certificate(State(app): State<Arc<App>>, _: SignedIn) -> Response {
    let (fingerprint, from_owner) = app.certificate.info();
    Json(json!({ "fingerprint": fingerprint, "own": from_owner })).into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewCertificate {
    /// The key and the certificates in PEM form.
    text: String,
    password: String,
}

async fn new_certificate(
    State(app): State<Arc<App>>,
    _: SignedIn,
    ends: Ends,
    Json(b): Json<NewCertificate>,
) -> Result<Response, Refusal> {
    app.auth.check(ends.remote.ip(), b.password).await?;
    let storage = |_| Refusal::from(Denied::Storage);
    let works = b.text.len() <= cert::SIZE && app.certificate.replace(&b.text).map_err(storage)?;
    if !works {
        let code = StatusCode::UNPROCESSABLE_ENTITY;
        return Err(Refusal(code, "certificate", None));
    }
    let fingerprint = app.certificate.info().0;
    crate::log(&format!("a new certificate, SHA-256 {fingerprint}"));
    Ok(Json(json!({})).into_response())
}

async fn reset_certificate(
    State(app): State<Arc<App>>,
    _: SignedIn,
    ends: Ends,
    Json(b): Json<Password>,
) -> Result<Response, Refusal> {
    app.auth.check(ends.remote.ip(), b.password).await?;
    let storage = |_| Refusal::from(Denied::Storage);
    app.certificate.reset().map_err(storage)?;
    crate::log("back to the certificate that this device made");
    Ok(Json(json!({})).into_response())
}

async fn version(State(app): State<Arc<App>>, _: SignedIn) -> Response {
    let i = &app.updates.info;
    let name = |v: Option<gluur_update::Version>| v.map(|v| v.to_string());
    let info = json!({
        "version": i.version.to_string(),
        "before": name(i.before),
        "failed": name(i.failed),
        "possible": i.possible,
        "damaged": i.damaged,
    });
    Json(info).into_response()
}

async fn update_permit(
    State(app): State<Arc<App>>,
    who: SignedIn,
    ends: Ends,
    Json(b): Json<Password>,
) -> Result<Response, Refusal> {
    let ip = ends.remote.ip();
    let permit = app.auth.permit(ip, b.password, &who.id).await?;
    Ok(Json(json!({ "permit": permit })).into_response())
}

async fn update(
    State(app): State<Arc<App>>,
    who: SignedIn,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, Refusal> {
    let permit = headers.get("update-permit").and_then(|v| v.to_str().ok());
    if !permit.is_some_and(|p| app.auth.is_permitted(p, &who.id)) {
        return Err(Denied::Wrong.into());
    }
    let version = app.updates.install(body, who.alive).await?;
    crate::log(&format!("version {version} is installed and starts now"));
    Ok(Json(json!({ "version": version.to_string() })).into_response())
}

async fn go_back(
    State(app): State<Arc<App>>,
    _: SignedIn,
    ends: Ends,
    Json(b): Json<Password>,
) -> Result<Response, Refusal> {
    app.auth.check(ends.remote.ip(), b.password).await?;
    app.updates.back()?;
    crate::log("back to the version before");
    Ok(Json(json!({})).into_response())
}

/// Asks the net role and shows its answer.
async fn ask_net(app: &App, message: ToNet) -> Result<Response, Refusal> {
    if !app.network.is_possible() {
        return Err(Refusal(StatusCode::CONFLICT, "no-network", None));
    }
    let answer = app.network.ask(message).await;
    let shown = match answer.ok_or(Denied::Busy)? {
        FromNet::State(s) => network::state(&s),
        FromNet::Found(all) => network::found(&all),
        FromNet::Refused(r) => {
            let (code, word) = match r {
                Refused::Settings => (StatusCode::UNPROCESSABLE_ENTITY, "network"),
                Refused::Radio => (StatusCode::CONFLICT, "radio"),
                Refused::Now => (StatusCode::CONFLICT, "network-now"),
                Refused::Storage => return Err(Denied::Storage.into()),
            };
            return Err(Refusal(code, word, None));
        }
    };
    Ok(Json(shown).into_response())
}

async fn show_network(State(app): State<Arc<App>>, _: SignedIn) -> Result<Response, Refusal> {
    if !app.network.is_possible() {
        return Ok(Json(json!({ "possible": false })).into_response());
    }
    ask_net(&app, ToNet::Look).await
}

async fn new_network(
    State(app): State<Arc<App>>,
    _: SignedIn,
    ends: Ends,
    Json(b): Json<network::New>,
) -> Result<Response, Refusal> {
    let ip = ends.remote.ip();
    let (password, settings) = b.split();
    app.auth.check(ip, password).await?;
    // The role checks it again, but it would close the link to a web role that sends nonsense.
    if !settings.is_possible() {
        return Err(Refusal(StatusCode::UNPROCESSABLE_ENTITY, "network", None));
    }
    let answer = ask_net(&app, ToNet::Try(settings)).await?;
    crate::log(&format!("new network settings from {}", ip.to_canonical()));
    Ok(answer)
}

async fn scan_network(State(app): State<Arc<App>>, _: SignedIn) -> Result<Response, Refusal> {
    ask_net(&app, ToNet::Scan).await
}

/// Who comes here has reached the device with the new settings. The net role refuses it before they are in use.
async fn keep_network(State(app): State<Arc<App>>, _: SignedIn) -> Result<Response, Refusal> {
    ask_net(&app, ToNet::Keep).await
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

async fn images(State(app): State<Arc<App>>, _: SignedIn) -> Result<Response, Refusal> {
    Ok(Json(app.images.list().await?).into_response())
}

async fn new_image(
    State(app): State<Arc<App>>,
    _: SignedIn,
    Json(b): Json<NewImage>,
) -> Result<Json<Received>, Refusal> {
    Ok(Json(app.images.begin(b).await?))
}

async fn image_part(
    State(app): State<Arc<App>>,
    mut who: SignedIn,
    Path(name): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<Received>, Refusal> {
    let at = headers.get("upload-offset").and_then(|v| v.to_str().ok());
    let at = at.and_then(|v| v.parse().ok()).ok_or(Problem::Place)?;
    let mut upload = app.images.part(name, at).await?;
    let mut body = body.into_data_stream();
    let (mut data, mut total) = (Vec::new(), 0);
    loop {
        let next = tokio::select! {
            biased;
            _ = who.alive.changed() => None,
            r = timeout(QUIET, body.next()) => r.ok().flatten(),
        };
        // When the connection breaks, what has arrived is still good.
        let end = match next {
            Some(Ok(b)) => {
                total += b.len();
                data.extend_from_slice(&b);
                false
            }
            _ => true,
        };
        if total > PART {
            return Err(Problem::Size.into());
        }
        if data.len() >= WRITE || end {
            upload = upload.write(std::mem::take(&mut data)).await?;
        }
        if end {
            return Ok(Json(upload.end().await?));
        }
    }
}

async fn delete_image(
    State(app): State<Arc<App>>,
    _: SignedIn,
    Path(name): Path<String>,
) -> Result<Response, Refusal> {
    let drive = app.desk.borrow().drive.clone();
    let inserted = drive.and_then(|d| d.inserted);
    if inserted.is_some_and(|(i, _)| i.name() == name) {
        return Err(Problem::Inserted.into());
    }
    crate::log(&format!("deletes the image {name:?}"));
    app.images.delete(name).await?;
    Ok(Json(json!({})).into_response())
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
pub async fn serve(
    listener: TcpListener,
    certificate: Arc<Certificate>,
    router: Router,
) -> io::Result<()> {
    let places = Arc::new(Semaphore::new(CONNECTIONS));
    let turns = Arc::new(Semaphore::new(1));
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
        let (tls, router) = (TlsAcceptor::from(certificate.config()), router.clone());
        let turns = turns.clone();
        tokio::spawn(async move {
            let _place = place;
            connection(socket, remote, tls, router, &turns).await;
        });
    }
}

/// Runs work that takes long in between, such as the keys and signatures of a new connection. Only one step of one of them runs at a time, and
/// everything else goes before it: many new connections at once must not hold up the video. Who only waits for the network does not keep the turn.
async fn in_turn<T>(turns: &Semaphore, work: impl Future<Output = T>) -> T {
    let mut work = pin!(work);
    loop {
        let mut turn = turns.acquire().await.ok();
        // Lets the runtime look for packets and pictures first.
        yield_now().await;
        let step = poll_fn(|cx| {
            // The second time something happened, so there is a next step.
            if turn.is_none() {
                return Poll::Ready(None);
            }
            let result = work.as_mut().poll(cx).map(Some);
            turn = None;
            result
        });
        if let Some(result) = step.await {
            return result;
        }
    }
}

async fn connection(
    socket: TcpStream,
    remote: SocketAddr,
    tls: TlsAcceptor,
    router: Router,
    turns: &Semaphore,
) {
    let Ok(local) = socket.local_addr() else {
        return;
    };
    let _ = socket.set_nodelay(true);
    // Data for a slow page waits with us, where old pictures can still be thrown away, and not in the kernel.
    let _ = socket2::SockRef::from(&socket).set_tcp_notsent_lowat(UNSENT);
    let Ok(Ok(stream)) = timeout(HANDSHAKE, in_turn(turns, tls.accept(socket))).await else {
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
