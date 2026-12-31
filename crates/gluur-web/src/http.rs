//! HTTPS connections, the page and the API.

use std::future::poll_fn;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::pin::pin;
use std::sync::Arc;
use std::task::Poll;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::body::{Body, Bytes};
use axum::extract::{
    DefaultBodyLimit, FromRequest, FromRequestParts, Path, Request, State, WebSocketUpgrade,
};
use axum::handler::Handler;
use axum::http::header::{self, HeaderMap, HeaderName, HeaderValue};
use axum::http::request::Parts;
use axum::http::{Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{self, get};
use axum::{Json, Router};
use base64::Engine;
use base64::prelude::BASE64_STANDARD_NO_PAD;
use futures_util::StreamExt;
use gluur_core::card;
use gluur_core::clock;
use gluur_core::hostname::Hostname;
use gluur_core::net::{FromNet, Refused, ToNet};
use gluur_core::ssh::{self, Key};
use gluur_core::usb_drive;
use gluur_core::usb_speed::Speed;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use qrcodegen::{QrCode, QrCodeEcc};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio::task::yield_now;
use tokio::time::{sleep, timeout};
use tokio_rustls::LazyConfigAcceptor;

use crate::agent::Agent;
use crate::auth::{Change, Denied, FIRST, PasskeyInfo, SessionInfo, SignedIn, UserInfo};
use crate::cert::{self, Certificate};
use crate::crowd::{Crowd, Place};
use crate::media::{NewImage, Problem, Received};
use crate::network;
use crate::passkey::{Answer, New, Site};
use crate::rights::{Need, Rights};
use crate::update::Failed;
use crate::{App, acme, files, hostname, live, mcp, system};
use gluur_core::screen::Dark;
use gluur_update::package::Installed;
use gluur_update::releases::Wanted;

const HANDSHAKE: Duration = Duration::from_secs(10);
const HEADERS: Duration = Duration::from_secs(10);
/// For a whole request body, except for uploads. Those may take long, but not without a word, see [`QUIET`].
const WHOLE: Duration = Duration::from_secs(10);
/// For the answers that are on their way when a connection has to end.
const GRACE: Duration = Duration::from_secs(10);
/// The largest request body, except for parts of images.
const BODY: usize = 4 * 1024;
/// The largest part of an image in one request. Between two of them the login is checked again.
const PART: usize = 8 * 1024 * 1024;
/// An upload from which nothing comes for so long is over. It can go on later.
const QUIET: Duration = Duration::from_secs(20);
/// Bytes that are written at once.
const WRITE: usize = 256 * 1024;
/// For programs, see `mcp`.
const MCP: &str = "/mcp";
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
        let word = match &f {
            Failed::Busy => return Denied::Busy.into(),
            Failed::Problem(gluur_update::package::Problem::Storage) => {
                return Denied::Storage.into();
            }
            f => f.word(),
        };
        Refusal(StatusCode::CONFLICT, word, None)
    }
}

impl From<Denied> for Refusal {
    fn from(d: Denied) -> Self {
        match d {
            Denied::Wrong => Refusal(StatusCode::FORBIDDEN, "wrong", None),
            Denied::Code => Refusal(StatusCode::FORBIDDEN, "code", None),
            Denied::WrongCode => Refusal(StatusCode::FORBIDDEN, "wrong-code", None),
            Denied::Clock => Refusal(StatusCode::FORBIDDEN, "clock", None),
            // Round up, so that the next try is not too early.
            Denied::Wait(t) => {
                Refusal(StatusCode::TOO_MANY_REQUESTS, "wait", Some(t.as_secs() + 1))
            }
            Denied::Guessed(t) => Refusal(
                StatusCode::TOO_MANY_REQUESTS,
                "guessed",
                Some(t.as_secs() + 1),
            ),
            Denied::Busy => Refusal(StatusCode::SERVICE_UNAVAILABLE, "busy", None),
            Denied::NotHere => Refusal(StatusCode::UNPROCESSABLE_ENTITY, "not-here", None),
            Denied::Unfit => Refusal(StatusCode::UNPROCESSABLE_ENTITY, "unfit", None),
            Denied::State => Refusal(StatusCode::CONFLICT, "state", None),
            Denied::Card => Refusal(StatusCode::FORBIDDEN, "card", None),
            Denied::Storage => Refusal(StatusCode::INTERNAL_SERVER_ERROR, "storage", None),
            Denied::Name => Refusal(StatusCode::CONFLICT, "address", None),
            Denied::Many => Refusal(StatusCode::CONFLICT, "passkeys", None),
            Denied::Rights => Refusal(StatusCode::FORBIDDEN, "rights", None),
            Denied::Last => Refusal(StatusCode::CONFLICT, "last", None),
            Denied::UserName => Refusal(StatusCode::UNPROCESSABLE_ENTITY, "user-name", None),
            Denied::Taken => Refusal(StatusCode::CONFLICT, "taken", None),
            Denied::Users => Refusal(StatusCode::CONFLICT, "users", None),
            Denied::Gone => Refusal(StatusCode::NOT_FOUND, "gone", None),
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

/// Before every request of a program: the token of a user, and never the login of a browser.
async fn permit_program(
    State(app): State<Arc<App>>,
    ends: Ends,
    mut request: Request,
    next: Next,
) -> Response {
    if !app.mcp.is_on() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Some(who) = mcp::bearer(request.headers()).and_then(|t| app.auth.program(t)) else {
        app.agents.refused(ends.remote.ip().to_canonical());
        let mut r = Refusal(StatusCode::UNAUTHORIZED, "token", None).into_response();
        r.headers_mut()
            .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        return r;
    };
    request.extensions_mut().insert(who);
    next.run(request).await
}

/// Before every request of the API: only who may do it gets further.
async fn permit(
    State((app, need)): State<(Arc<App>, Need)>,
    mut request: Request,
    next: Next,
) -> Response {
    let old = cookie(request.headers());
    let who = old.and_then(|c| app.auth.session(c));
    if old.is_some() && who.is_none() && request.uri().path() == LIVE {
        // A page is still open after the server has started again. A browser does not tell the page why a connection was refused, so the page
        // would try again for ever. It gets no further than this.
        let (mut parts, _) = request.into_parts();
        return match WebSocketUpgrade::from_request_parts(&mut parts, &()).await {
            Ok(ws) => ws.max_message_size(1024).on_upgrade(live::log_in_first),
            Err(_) => Refusal(StatusCode::UNAUTHORIZED, "login", None).into_response(),
        };
    }
    if need != Need::Nothing {
        let Some(who) = &who else {
            return Refusal(StatusCode::UNAUTHORIZED, "login", None).into_response();
        };
        if !who.may(need) {
            return Refusal::from(Denied::Rights).into_response();
        }
    }
    if let Some(who) = who {
        request.extensions_mut().insert(who);
    }
    next.run(request).await
}

/// `permit` has found out who it is.
impl<S: Sync> FromRequestParts<S> for SignedIn {
    type Rejection = Refusal;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Refusal> {
        let who = parts.extensions.get::<SignedIn>().cloned();
        who.ok_or(Refusal(StatusCode::UNAUTHORIZED, "login", None))
    }
}

/// The body of a request. It can take long to arrive, so afterwards the user must still have the same rights.
struct Given<T>(T);

impl<T: DeserializeOwned, S: Send + Sync> FromRequest<S> for Given<T> {
    type Rejection = Response;

    async fn from_request(request: Request, state: &S) -> Result<Self, Response> {
        let who = request.extensions().get::<SignedIn>().cloned();
        let body = in_time(Json::<T>::from_request(request, state)).await?;
        let Json(body) = body.map_err(IntoResponse::into_response)?;
        if let Some(Err(d)) = who.map(|w| w.still()) {
            return Err(Refusal::from(d).into_response());
        }
        Ok(Given(body))
    }
}

/// The body must not keep the connection busy for ever.
async fn in_time<T>(body: impl Future<Output = T>) -> Result<T, Response> {
    let slow = |_| Refusal(StatusCode::REQUEST_TIMEOUT, "slow", None).into_response();
    timeout(WHOLE, body).await.map_err(slow)
}

/// The body of a request, as it is.
struct Plain(Bytes);

impl<S: Send + Sync> FromRequest<S> for Plain {
    type Rejection = Response;

    async fn from_request(request: Request, state: &S) -> Result<Self, Response> {
        let body = in_time(Bytes::from_request(request, state)).await?;
        body.map(Plain).map_err(IntoResponse::into_response)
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
async fn guard(State(app): State<Arc<App>>, request: Request, next: Next) -> Response {
    let _busy = request.extensions().get::<Arc<Place>>().map(|place| {
        let person = cookie(request.headers()).and_then(|c| app.auth.session(c));
        let program = || {
            let token = mcp::bearer(request.headers()).filter(|_| app.mcp.is_on());
            token.and_then(|t| app.auth.program(t))
        };
        let who = person.or_else(program);
        place.request(who.as_ref().map(|w| w.user.as_str()))
    });
    let changes =
        request.method() != Method::GET || request.headers().contains_key(header::UPGRADE);
    // Programs are no browsers and send no origin. A browser always does, so another page cannot reach it.
    let program = request.uri().path() == MCP && !request.headers().contains_key(header::ORIGIN);
    let mut response = if changes && !program && !from_our_page(request.headers()) {
        Refusal(StatusCode::FORBIDDEN, "origin", None).into_response()
    } else {
        next.run(request).await
    };
    let h = response.headers_mut();
    for (name, value) in [
        (
            header::CONTENT_SECURITY_POLICY,
            // The browser can read the list of updates, when somebody asks for that. See `releases.js`.
            "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; connect-src 'self' https://gluur.github.io/updates.json; \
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
    /// The same, packed with gzip.
    gzip: Option<&'static [u8]>,
}

/// A file that `build.rs` has made.
macro_rules! built {
    ($file:literal) => {
        include_bytes!(concat!(env!("OUT_DIR"), "/", $file))
    };
}

/// A file of the page as it is.
macro_rules! file {
    ($file:literal) => {
        include_bytes!(concat!("../../../page/", $file))
    };
}

const HTML: &str = "text/html; charset=utf-8";
const JS: &str = "text/javascript; charset=utf-8";
const SVG: &str = "image/svg+xml";
const ASSETS: &[Asset] = &[
    Asset {
        path: "/",
        kind: HTML,
        data: file!("index.html"),
        gzip: Some(built!("index.html.gz")),
    },
    Asset {
        path: "/style.css",
        kind: "text/css; charset=utf-8",
        data: file!("style.css"),
        gzip: Some(built!("style.css.gz")),
    },
    // All modules of the page in one.
    Asset {
        path: "/app.js",
        kind: JS,
        data: built!("app.js"),
        gzip: Some(built!("app.js.gz")),
    },
    Asset {
        path: "/icon.svg",
        kind: SVG,
        data: file!("icon.svg"),
        gzip: None,
    },
    Asset {
        path: "/icon-small.svg",
        kind: SVG,
        data: file!("icon-small.svg"),
        gzip: None,
    },
    Asset {
        path: "/wordmark.svg",
        kind: SVG,
        data: file!("wordmark.svg"),
        gzip: None,
    },
];

/// Single modules, for the tests of the page. No release has them.
#[cfg(debug_assertions)]
macro_rules! sources {
    ($($file:literal)*) => {
        &[$(Asset { path: concat!("/source/", $file), kind: JS, data: file!($file), gzip: None },)*]
    };
}

#[cfg(debug_assertions)]
const SOURCES: &[Asset] = sources!(
    "acme.js" "api.js" "board.js" "card.js" "codes.js" "dom.js" "drive.js" "hostname.js" "input.js" "keys.js"
    "layout.js" "layouts.js" "live.js" "mouse.js" "names.js" "network.js" "passkeys.js" "paste.js" "peek.js" "releases.js"
    "reset.js" "screen.js" "settings.js" "ssh.js" "time.js" "tokens.js" "update.js" "usb-drive.js" "usb-speed.js"
    "users.js"
);
#[cfg(not(debug_assertions))]
const SOURCES: &[Asset] = &[];

/// One way in which a file is sent.
#[derive(Clone)]
struct Form {
    data: &'static [u8],
    /// Each form has its own.
    tag: HeaderValue,
}

impl Form {
    fn new(data: &'static [u8]) -> Form {
        let tag = format!("\"{}\"", files::hex(&Sha256::digest(data)[..8]));
        let tag = HeaderValue::try_from(tag).expect("a quoted number");
        Form { data, tag }
    }
}

/// Whether the browser takes an answer that is packed with gzip: it names it, or `*` without naming it, with a weight above 0.
fn accepts_gzip(headers: &HeaderMap) -> bool {
    let (mut named, mut any) = (None, None);
    let lines = headers.get_all(header::ACCEPT_ENCODING).iter();
    let items = lines.filter_map(|v| v.to_str().ok());
    for item in items.flat_map(|v| v.split(',')) {
        let mut parts = item.split(';').map(str::trim);
        let coding = parts.next().unwrap_or_default();
        let wanted = parts.all(|p| match p.split_once('=') {
            Some((k, q)) if k.trim().eq_ignore_ascii_case("q") => {
                let q = q.trim().parse::<f32>();
                q.is_ok_and(|q| q > 0.0 && q <= 1.0)
            }
            _ => true,
        });
        if coding.eq_ignore_ascii_case("gzip") || coding.eq_ignore_ascii_case("x-gzip") {
            named = Some(wanted);
        } else if coding == "*" {
            any = Some(wanted);
        }
    }
    named.or(any) == Some(true)
}

fn asset(a: &Asset, plain: &Form, gzip: Option<&Form>, headers: &HeaderMap) -> Response {
    let packed = gzip.filter(|_| accepts_gzip(headers));
    let form = packed.unwrap_or(plain);
    let same = headers.get(header::IF_NONE_MATCH) == Some(&form.tag);
    let mut r = if same {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        let mut r = ([(header::CONTENT_TYPE, a.kind)], form.data).into_response();
        if packed.is_some() {
            r.headers_mut()
                .insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        }
        r
    };
    if gzip.is_some() {
        r.headers_mut()
            .insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    }
    r.headers_mut().insert(header::ETAG, form.tag.clone());
    // Keep it, but ask each time, so that a new version shows at once.
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    r
}

/// Makes the list of all requests, so that none can exist without saying what it needs.
macro_rules! api {
    ($($method:ident $path:literal $need:expr => $handler:expr;)*) => {
        /// Method, path and what it needs.
        pub const API: &[(&str, &str, Need)] = &[$((stringify!($method), $path, $need),)*];

        fn api(app: &Arc<App>) -> Router<Arc<App>> {
            Router::new()$(.route(
                $path,
                routing::$method($handler)
                    .route_layer(middleware::from_fn_with_state((app.clone(), $need), permit)),
            ))*
        }
    };
}

const LIVE: &str = "/api/live";
const SETTINGS: Need = Need::All(Rights::SETTINGS);
const IMAGES: Need = Need::All(Rights::IMAGES);
const UPDATES: Need = Need::All(Rights::UPDATES);
const USERS: Need = Need::All(Rights::USERS);
const ADMINISTRATOR: Need = Need::All(Rights::ALL);

api! {
    get "/api/state" Need::Nothing => state;
    post "/api/setup" Need::Nothing => setup;
    post "/api/login" Need::Nothing => login;
    post "/api/passkey-login/new" Need::Nothing => passkey_question;
    post "/api/passkey-login" Need::Nothing => passkey_login;
    // Everybody cares for the own login.
    post "/api/logout" Need::Login => logout;
    post "/api/password" Need::Login => password;
    get "/api/sessions" Need::Login => sessions;
    delete "/api/sessions/{id}" Need::Login => end_session;
    get "/api/passkeys" Need::Login => passkeys;
    post "/api/passkeys" Need::Login => add_passkey;
    post "/api/passkeys/new" Need::Login => new_passkey;
    delete "/api/passkeys/{id}" Need::Login => remove_passkey;
    get "/api/codes" Need::Login => codes;
    post "/api/codes" Need::Login => turn_on_codes;
    delete "/api/codes" Need::Login => turn_off_codes;
    post "/api/codes/new" Need::Login => new_codes;
    post "/api/codes/recovery" Need::Login => recovery_codes;
    // Everybody makes tokens only for the own user, but not everybody lets programs in.
    get "/api/tokens" Need::Login => tokens;
    post "/api/tokens" Need::Login => new_token;
    delete "/api/tokens/{id}" Need::Login => remove_token;
    post "/api/mcp" SETTINGS => switch_mcp;
    get "/api/users" USERS => users;
    post "/api/users" USERS => new_user;
    post "/api/users/{id}" USERS => change_user;
    delete "/api/users/{id}" USERS => delete_user;
    get "/api/certificate" SETTINGS => certificate;
    // With a certificate whose key somebody else has, that person could read the logins of all others. This one has a larger body.
    post "/api/certificate" ADMINISTRATOR => new_certificate.layer(DefaultBodyLimit::max(2 * cert::SIZE));
    post "/api/certificate/reset" ADMINISTRATOR => reset_certificate;
    // The same: this gives the device another certificate, and says where it asks for it.
    get "/api/acme" ADMINISTRATOR => show_acme;
    post "/api/acme" ADMINISTRATOR => new_acme.layer(DefaultBodyLimit::max(2 * cert::SIZE));
    get "/api/network" SETTINGS => show_network;
    post "/api/network" SETTINGS => new_network;
    post "/api/network/scan" SETTINGS => scan_network;
    post "/api/network/keep" SETTINGS => keep_network;
    get "/api/time" SETTINGS => show_time;
    post "/api/time" SETTINGS => new_time;
    get "/api/usb-drive" ADMINISTRATOR => show_drive;
    post "/api/usb-drive" ADMINISTRATOR => new_drive_time;
    post "/api/usb-drive/open" ADMINISTRATOR => open_drive;
    get "/api/usb-speed" SETTINGS => show_usb_speed;
    post "/api/usb-speed" SETTINGS => new_usb_speed;
    get "/api/screen" SETTINGS => show_screen;
    post "/api/screen" SETTINGS => new_screen;
    get "/api/mouse" SETTINGS => show_mouse;
    post "/api/mouse" SETTINGS => new_mouse;
    // Whoever has SSH and the password of root can do everything.
    // Everybody would have to log in at another address. This one asks for the password, so whoever does it can log in there.
    get "/api/hostname" ADMINISTRATOR => show_hostname;
    post "/api/hostname" ADMINISTRATOR => new_hostname;
    get "/api/reset" ADMINISTRATOR => show_reset;
    post "/api/reset" ADMINISTRATOR => erase_settings;
    get "/api/ssh" ADMINISTRATOR => show_ssh;
    post "/api/ssh" ADMINISTRATOR => switch_ssh;
    post "/api/ssh/confirm" ADMINISTRATOR => confirm_question;
    post "/api/ssh/root" ADMINISTRATOR => take_root;
    // Text of these can have twice the length in JSON.
    post "/api/ssh/keys" ADMINISTRATOR => add_keys.layer(DefaultBodyLimit::max(2 * ssh::TEXT_MAX + 8192));
    post "/api/ssh/keys/remove" ADMINISTRATOR => remove_key;
    get "/api/update" UPDATES => version;
    put "/api/update" UPDATES => update;
    post "/api/update/permit" UPDATES => update_permit;
    post "/api/update/back" UPDATES => go_back;
    post "/api/update/look" UPDATES => set_look;
    get "/api/update/fetch" UPDATES => fetching;
    post "/api/update/fetch" UPDATES => fetch_update;
    get "/api/images" Need::Any(Rights::DRIVE.and(Rights::IMAGES)) => images;
    post "/api/images" IMAGES => new_image;
    get "/api/card" Need::Any(Rights::DRIVE.and(Rights::IMAGES)) => show_card;
    post "/api/card" ADMINISTRATOR => change_card;
    put "/api/images/{name}" IMAGES => image_part;
    delete "/api/images/{name}" IMAGES => delete_image;
    // Its messages need more, see `live`.
    get "/api/live" Need::All(Rights::WATCH) => live_connection;
}

pub fn router(app: Arc<App>) -> Router {
    let mut r = api(&app);
    for a in ASSETS.iter().chain(SOURCES) {
        let (plain, gzip) = (Form::new(a.data), a.gzip.map(Form::new));
        r = r.route(
            a.path,
            get(move |h: HeaderMap| async move { asset(a, &plain, gzip.as_ref(), &h) }),
        );
    }
    let mcp = routing::post(use_mcp)
        .layer(DefaultBodyLimit::max(mcp::BODY))
        .route_layer(middleware::from_fn_with_state(app.clone(), permit_program));
    r.route(MCP, mcp)
        .fallback(async || {
            (
                StatusCode::NOT_FOUND,
                [(header::CONTENT_TYPE, HTML)],
                "Not found",
            )
        })
        .layer(DefaultBodyLimit::max(BODY))
        .layer(middleware::from_fn_with_state(app.clone(), guard))
        .with_state(app)
}

async fn state(
    State(app): State<Arc<App>>,
    who: Result<SignedIn, Refusal>,
    site: Result<Site, Refusal>,
) -> Response {
    let new = app.auth.needs_setup();
    let state = json!({
        "setup": new,
        // Whoever sets it up must choose.
        "look": new && app.look.is_possible(),
        "card": app.auth.closed().map(crate::import::Closed::word),
        "signedIn": who.is_ok(),
        "user": who.ok().map(|w| json!({ "id": w.user, "name": w.name, "rights": w.shown(), "offered": w.offered })),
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
    /// Of the first user.
    #[serde(default)]
    name: Option<String>,
    password: String,
    /// The device looks for updates every day.
    #[serde(default)]
    look: bool,
}

async fn setup(
    State(app): State<Arc<App>>,
    ends: Ends,
    Browser(browser): Browser,
    headers: HeaderMap,
    Given(b): Given<Setup>,
) -> Result<Response, Refusal> {
    let ahead = browser_ahead(&headers);
    let (ip, name) = (ends.remote.ip(), b.name.as_deref().unwrap_or(FIRST));
    let c = app.auth.setup(ip, &browser, name, b.password).await?;
    crate::log(&format!("the setup is done, from {}", ip.to_canonical()));
    if let Some(who) = app.auth.session(&c) {
        take_time(&app, &who, ahead);
    }
    // The user is there now, so a problem with this must not look like one with the setup. The page of the updates shows what is so.
    if b.look
        && let Err(e) = app.look.set(true)
    {
        crate::log(&format!(
            "cannot store that the device looks for updates: {e}"
        ));
    }
    Ok(with_cookie(&c, true))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Login {
    /// Not needed if there is only one user.
    #[serde(default)]
    name: String,
    password: String,
    /// From the app, or a recovery code, for users who turned that on.
    #[serde(default)]
    code: Option<String>,
}

async fn login(
    State(app): State<Arc<App>>,
    ends: Ends,
    Browser(browser): Browser,
    headers: HeaderMap,
    Given(b): Given<Login>,
) -> Result<Response, Refusal> {
    let ahead = browser_ahead(&headers);
    let ip = ends.remote.ip().to_canonical();
    let code = b.code.as_deref();
    let result = app.auth.login(ip, &browser, &b.name, b.password, code);
    match result.await {
        Ok(c) => {
            if let Some(who) = app.auth.session(&c) {
                who.log(&format!("logs in from {ip}"));
                app.panel.login();
                take_time(&app, &who, ahead);
            }
            Ok(with_cookie(&c, true))
        }
        Err(d) => {
            if d == Denied::Wrong {
                // Not the name: people type their password there by mistake.
                crate::log(&format!("wrong name or password from {ip}"));
            }
            Err(d.into())
        }
    }
}

async fn logout(State(app): State<Arc<App>>, who: SignedIn) -> Response {
    app.auth.end(&who.user, &who.id);
    with_cookie("", false)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewPassword {
    old: String,
    new: String,
    /// Also remove the passkeys and the tokens. That is what happens when nothing is said about it.
    #[serde(default = "yes")]
    others: bool,
}

fn yes() -> bool {
    true
}

async fn password(
    State(app): State<Arc<App>>,
    who: SignedIn,
    ends: Ends,
    Browser(browser): Browser,
    Given(b): Given<NewPassword>,
) -> Result<Response, Refusal> {
    let c = app
        .auth
        .change_password(ends.remote.ip(), &browser, &who, b.old, b.new, b.others)
        .await?;
    who.log(if b.others {
        "has a new password; all other sessions, passkeys and tokens of this user ended"
    } else {
        "has a new password; all other sessions of this user ended, passkeys and tokens stay"
    });
    Ok(with_cookie(&c, true))
}

async fn passkeys(State(app): State<Arc<App>>, who: SignedIn) -> Json<Vec<PasskeyInfo>> {
    Json(app.auth.passkeys(&who))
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
    Given(b): Given<Password>,
) -> Result<Response, Refusal> {
    let ip = ends.remote.ip();
    let question = app.auth.new_passkey(ip, &who, b.password).await?;
    Ok(Json(json!({ "question": question })).into_response())
}

async fn add_passkey(
    State(app): State<Arc<App>>,
    who: SignedIn,
    site: Site,
    Given(b): Given<New>,
) -> Result<Response, Refusal> {
    app.auth.add_passkey(&b, &who, &site)?;
    who.log(&format!("adds a passkey for {}", site.name));
    Ok(Json(json!({})).into_response())
}

async fn remove_passkey(
    State(app): State<Arc<App>>,
    who: SignedIn,
    Path(id): Path<String>,
) -> Result<Response, Refusal> {
    if !app.auth.remove_passkey(&who, &id)? {
        return Err(Refusal(StatusCode::NOT_FOUND, "gone", None));
    }
    who.log("removes a passkey");
    Ok(Json(json!({})).into_response())
}

async fn codes(State(app): State<Arc<App>>, who: SignedIn) -> Result<Response, Refusal> {
    let info = app.auth.codes(&who)?;
    // The page compares it with its own clock.
    let info = json!({ "on": info.on, "recovery": info.recovery, "time": crate::codes::now() });
    Ok(Json(info).into_response())
}

async fn new_codes(
    State(app): State<Arc<App>>,
    who: SignedIn,
    ends: Ends,
    headers: HeaderMap,
    Given(b): Given<Password>,
) -> Result<Response, Refusal> {
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok());
    // Long enough for a name, and the picture still has large enough squares.
    let device: String = host.unwrap_or("device").chars().take(64).collect();
    let made = app
        .auth
        .new_codes(ends.remote.ip(), &who, b.password, &device);
    let (secret, link) = made.await?;
    let picture = QrCode::encode_text(&link, QrCodeEcc::Medium).ok();
    let rows = picture.map(|p| {
        let square = |x, y| if p.get_module(x, y) { '1' } else { '0' };
        let row = |y| (0..p.size()).map(|x| square(x, y)).collect::<String>();
        (0..p.size()).map(row).collect::<Vec<_>>()
    });
    let answer = json!({ "secret": secret, "link": link, "picture": rows });
    Ok(Json(answer).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Code {
    code: String,
}

async fn turn_on_codes(
    State(app): State<Arc<App>>,
    who: SignedIn,
    Given(b): Given<Code>,
) -> Result<Response, Refusal> {
    let recovery = app.auth.turn_on_codes(&who, &b.code)?;
    who.log("turns on login codes; all other sessions of this user ended");
    Ok(Json(json!({ "recovery": recovery })).into_response())
}

async fn turn_off_codes(
    State(app): State<Arc<App>>,
    who: SignedIn,
    ends: Ends,
    Given(b): Given<Password>,
) -> Result<Response, Refusal> {
    app.auth.check(ends.remote.ip(), &who, b.password).await?;
    app.auth.turn_off_codes(&who)?;
    who.log("turns off login codes");
    Ok(Json(json!({})).into_response())
}

async fn recovery_codes(
    State(app): State<Arc<App>>,
    who: SignedIn,
    ends: Ends,
    Given(b): Given<Password>,
) -> Result<Response, Refusal> {
    app.auth.check(ends.remote.ip(), &who, b.password).await?;
    let recovery = app.auth.new_recovery_codes(&who)?;
    who.log("has new recovery codes");
    Ok(Json(json!({ "recovery": recovery })).into_response())
}

/// The certificate that a program on another computer has to trust, for everybody who may make a token. It is no secret: every connection shows
/// it. Its key is never here.
fn trust(app: &App) -> serde_json::Value {
    let (now, acme) = (&app.certificate, app.certificate.is_acme());
    let (_, from_owner) = now.info();
    let root = if acme {
        app.acme.trusted()
    } else {
        now.alone()
    };
    let about = now.about();
    json!({
        "from": if acme { "acme" } else if from_owner { "owner" } else { "device" },
        "pem": root.as_deref().map(cert::pem),
        "fingerprint": root.as_deref().map(cert::fingerprint),
        "names": about.as_ref().map_or(&[][..], |a| &a.names),
        "more": about.as_ref().map_or(0, |a| a.more),
    })
}

async fn tokens(State(app): State<Arc<App>>, who: SignedIn) -> Result<Response, Refusal> {
    let tokens = app.auth.tokens(&who)?;
    let info = json!({ "on": app.mcp.is_on(), "time": crate::codes::now(), "tokens": tokens, "trust": trust(&app) });
    Ok(Json(info).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewToken {
    name: String,
    /// `null` for a token that never ends. It must be there, so that nobody gets such a one by mistake.
    #[serde(deserialize_with = "Option::deserialize")]
    days: Option<u32>,
    password: String,
}

async fn new_token(
    State(app): State<Arc<App>>,
    who: SignedIn,
    ends: Ends,
    Given(b): Given<NewToken>,
) -> Result<Response, Refusal> {
    let made = app
        .auth
        .add_token(ends.remote.ip(), &who, &b.name, b.days, b.password);
    let token = made.await?;
    let end = b
        .days
        .map_or("never ends".to_owned(), |d| format!("ends in {d} days"));
    who.log(&format!("makes the token {:?}, which {end}", b.name.trim()));
    Ok(Json(json!({ "token": token })).into_response())
}

async fn remove_token(
    State(app): State<Arc<App>>,
    who: SignedIn,
    Path(id): Path<String>,
) -> Result<Response, Refusal> {
    let name = app.auth.remove_token(&who, &id)?;
    who.log(&format!("removes the token {name:?}"));
    Ok(Json(json!({})).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SwitchMcp {
    on: bool,
    /// Only to turn it on: the other way must be quick.
    #[serde(default)]
    password: String,
}

async fn switch_mcp(
    State(app): State<Arc<App>>,
    who: SignedIn,
    ends: Ends,
    Given(b): Given<SwitchMcp>,
) -> Result<Response, Refusal> {
    if b.on {
        app.auth.check(ends.remote.ip(), &who, b.password).await?;
        who.still()?;
    }
    let stored = app.mcp.set(b.on);
    if !b.on {
        app.agents.end();
    }
    who.log(if b.on {
        "lets programs in"
    } else {
        "lets no programs in"
    });
    stored.map_err(|_| Refusal::from(Denied::Storage))?;
    Ok(Json(json!({})).into_response())
}

async fn use_mcp(
    State(app): State<Arc<App>>,
    who: SignedIn,
    ends: Ends,
    headers: HeaderMap,
    Plain(body): Plain,
) -> Response {
    let remote = ends.remote.ip().to_canonical();
    mcp::answer(Agent { app, who, remote }, &headers, &body).await
}

async fn passkey_question(State(app): State<Arc<App>>, _: Site) -> Response {
    Json(json!({ "question": app.auth.passkey_question() })).into_response()
}

async fn passkey_login(
    State(app): State<Arc<App>>,
    site: Site,
    ends: Ends,
    Browser(browser): Browser,
    headers: HeaderMap,
    Given(b): Given<Answer>,
) -> Result<Response, Refusal> {
    let ahead = browser_ahead(&headers);
    let ip = ends.remote.ip().to_canonical();
    let result = app.auth.passkey_login(ip, &browser, &b, &site);
    match result.as_ref().ok().and_then(|c| app.auth.session(c)) {
        Some(who) => {
            who.log(&format!("logs in with a passkey from {ip}"));
            app.panel.login();
            take_time(&app, &who, ahead);
        }
        None => crate::log(&format!("refused a passkey from {ip}")),
    }
    Ok(with_cookie(&result?, true))
}

async fn certificate(State(app): State<Arc<App>>, _: SignedIn) -> Response {
    let (fingerprint, from_owner) = app.certificate.info();
    let about = app.certificate.about().map(|a| {
        json!({ "name": a.name, "names": a.names, "more": a.more, "from": a.from, "until": a.until })
    });
    Json(json!({ "fingerprint": fingerprint, "own": from_owner, "acme": app.certificate.is_acme(), "renewed": app.certificate.renewed(), "about": about })).into_response()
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
    who: SignedIn,
    ends: Ends,
    Given(b): Given<NewCertificate>,
) -> Result<Response, Refusal> {
    app.auth.check(ends.remote.ip(), &who, b.password).await?;
    let storage = |_| Refusal::from(Denied::Storage);
    // Otherwise a certificate that arrives now would take its place.
    app.acme.stop();
    let works = b.text.len() <= cert::SIZE && app.certificate.replace(&b.text).map_err(storage)?;
    if !works {
        let code = StatusCode::UNPROCESSABLE_ENTITY;
        return Err(Refusal(code, "certificate", None));
    }
    app.acme.forget().map_err(storage)?;
    let fingerprint = app.certificate.info().0;
    who.log(&format!("sets a new certificate, SHA-256 {fingerprint}"));
    Ok(Json(json!({})).into_response())
}

async fn reset_certificate(
    State(app): State<Arc<App>>,
    who: SignedIn,
    ends: Ends,
    Given(b): Given<Password>,
) -> Result<Response, Refusal> {
    app.auth.check(ends.remote.ip(), &who, b.password).await?;
    let storage = |_| Refusal::from(Denied::Storage);
    app.acme.forget().map_err(storage)?;
    app.certificate.reset().map_err(storage)?;
    who.log("goes back to the certificate that this device made");
    Ok(Json(json!({})).into_response())
}

async fn show_acme(State(app): State<Arc<App>>, _: SignedIn) -> Response {
    Json(app.acme.show(&app)).into_response()
}

/// Without a root certificate it only finds the one of the server, for the person to compare. With one it asks for a certificate, and
/// [`show_acme`] says how that goes.
async fn new_acme(
    State(app): State<Arc<App>>,
    who: SignedIn,
    ends: Ends,
    Given(mut b): Given<acme::Form>,
) -> Result<Response, Refusal> {
    let password = std::mem::take(&mut b.password);
    let plan = b.check();
    let plan = plan.map_err(|word| Refusal(StatusCode::UNPROCESSABLE_ENTITY, word, None))?;
    app.auth.check(ends.remote.ip(), &who, password).await?;
    if !plan.has_root() {
        who.log(&format!("looks for an ACME server {}", plan.text()));
        return Ok(Json(app.acme.root(&app, &plan).await).into_response());
    }
    who.log(&format!("wants a certificate {}", plan.text()));
    app.acme.begin(app.clone(), plan);
    Ok(Json(json!({})).into_response())
}

async fn version(State(app): State<Arc<App>>, who: SignedIn) -> Response {
    // Usually the live connection says so, but this user may not have one.
    if !who.rights.has(Rights::WATCH) {
        app.updates.used();
    }
    let u = &app.updates;
    let i = &u.info;
    let name = |v: Option<gluur_update::Version>| v.map(|v| v.to_string());
    let info = json!({
        "version": i.version.to_string(),
        "before": name(i.before),
        "failed": name(i.failed),
        "possible": i.possible,
        "damaged": i.damaged,
        "board": u.board,
        "new": u.is_new(),
        "system": name(i.system),
        "system_before": name(i.system_before),
        "system_failed": name(i.system_failed.map(|f| f.version)),
        "why": i.system_failed.map(|f| f.why.outside()),
        // The one that should run does not start.
        "system_unchosen": i.system_unchosen,
        "test_keys": app.test_keys,
        "look": app.look.show(),
        "fetch": u.fetching(),
    });
    Json(info).into_response()
}

async fn update_permit(
    State(app): State<Arc<App>>,
    who: SignedIn,
    ends: Ends,
    Given(b): Given<Password>,
) -> Result<Response, Refusal> {
    let ip = ends.remote.ip();
    let permit = app.auth.permit(ip, &who, b.password).await?;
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
    let length = headers.get(header::CONTENT_LENGTH);
    let length = length.and_then(|v| v.to_str().ok()?.parse().ok());
    let done = app.updates.install(body, length, who.alive.clone()).await;
    app.updates.note(&done);
    let (version, system) = match done? {
        Installed::Server(v) => {
            who.log(&format!("installed version {v}, which starts now"));
            (v, false)
        }
        Installed::System(v) => {
            who.log(&format!(
                "installed system {v}, and the device restarts now"
            ));
            (v, true)
        }
    };
    let answer = json!({ "version": version.to_string(), "system": system });
    Ok(Json(answer).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct On {
    on: bool,
}

/// Whether the device looks for updates by itself.
async fn set_look(
    State(app): State<Arc<App>>,
    who: SignedIn,
    Given(b): Given<On>,
) -> Result<Response, Refusal> {
    if !app.look.set(b.on).map_err(|_| Denied::Storage)? {
        return Err(Failed::Never.into());
    }
    let does = if b.on { "looks" } else { "does not look" };
    who.log(&format!("the device {does} for updates by itself"));
    Ok(Json(app.look.show()).into_response())
}

/// How far the update is that somebody chose from the list.
async fn fetching(State(app): State<Arc<App>>, _: SignedIn) -> Response {
    show_fetching(&app)
}

fn show_fetching(app: &App) -> Response {
    Json(json!({ "fetch": app.updates.fetching() })).into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Chosen {
    kind: String,
    version: String,
}

/// The device gets this version from GitHub and installs it. Nobody has to type a password for this: only a version that is newer than what
/// runs, that is in the public list and that has our signature can come this way.
async fn fetch_update(
    State(app): State<Arc<App>>,
    who: SignedIn,
    Given(b): Given<Chosen>,
) -> Result<Response, Refusal> {
    let wanted: Wanted = format!("{} {}", b.kind, b.version)
        .parse()
        .map_err(|()| Refusal(StatusCode::UNPROCESSABLE_ENTITY, "request", None))?;
    if let Some(begun) = app.updates.begin(wanted)? {
        who.log(&format!("lets the device get {wanted} from GitHub"));
        let a = app.clone();
        tokio::spawn(async move {
            let alive = who.alive.clone();
            a.updates.fetch(begun, alive, |text| who.log(text)).await;
        });
    }
    Ok(show_fetching(&app))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Back {
    password: String,
    /// The whole system, and not only the server.
    #[serde(default)]
    system: bool,
}

async fn go_back(
    State(app): State<Arc<App>>,
    who: SignedIn,
    ends: Ends,
    Given(b): Given<Back>,
) -> Result<Response, Refusal> {
    app.auth.check(ends.remote.ip(), &who, b.password).await?;
    if b.system {
        app.updates.system_back()?;
        who.log("goes back to the system before, and the device restarts now");
        return Ok(Json(json!({})).into_response());
    }
    app.updates.back()?;
    who.log("goes back to the version before");
    Ok(Json(json!({})).into_response())
}

/// When the tiny screen on the device turns off, in minutes. 0 is never.
async fn show_screen(State(app): State<Arc<App>>, _: SignedIn) -> Result<Response, Refusal> {
    let p = &app.panel;
    let mains: Vec<_> = p.mains().iter().map(|m| m.name()).collect();
    let info = json!({ "possible": p.is_possible(), "button": p.button, "touch": p.touch, "minutes": p.dark().minutes(), "works": p.works(), "can_press": p.can_press, "power_buttons": p.may_press(), "rotation": p.turned(), "main": p.main().name(), "mains": mains, "live": p.is_live() });
    Ok(Json(info).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewScreen {
    minutes: Option<u8>,
    power_buttons: Option<bool>,
    /// Degrees clockwise: 0, 90, 180 or 270.
    rotation: Option<u16>,
    /// The page that comes first.
    main: Option<String>,
    /// Whether it may show the picture of the attached computer.
    live: Option<bool>,
    /// Turn it on now. There is no way to turn it off.
    #[serde(default)]
    on: bool,
}

async fn new_screen(
    State(app): State<Arc<App>>,
    who: SignedIn,
    Given(b): Given<NewScreen>,
) -> Result<Response, Refusal> {
    if !app.panel.is_possible() {
        return Err(Refusal(StatusCode::CONFLICT, "no-screen", None));
    }
    let wrong = Refusal(StatusCode::UNPROCESSABLE_ENTITY, "request", None);
    if b.minutes.is_none()
        && b.power_buttons.is_none()
        && b.rotation.is_none()
        && b.main.is_none()
        && b.live.is_none()
        && !b.on
    {
        return Err(wrong);
    }
    let dark = match b.minutes.map(Dark::from_minutes) {
        Some(None) => return Err(wrong),
        d => d.flatten(),
    };
    let turn = match b.rotation.map(crate::panel::quarters) {
        Some(None) => return Err(wrong),
        t => t.flatten(),
    };
    let find = |m: &String| app.panel.mains().iter().find(|p| p.name() == m);
    let main = match b.main.as_ref().map(find) {
        Some(None) => return Err(wrong),
        m => m.flatten(),
    };
    if let Some(main) = main {
        let saved = app.panel.set_main(*main);
        saved.map_err(|_| Refusal::from(Denied::Storage))?;
        who.log(&format!(
            "makes `{}` the main page on the screen of the device",
            main.name()
        ));
    }
    if let Some(quarters) = turn {
        let saved = app.panel.turn(quarters);
        saved.map_err(|_| Refusal::from(Denied::Storage))?;
        who.log(&format!(
            "turns the picture on the screen of the device to {} degrees",
            app.panel.turned()
        ));
    }
    if let Some(on) = b.live {
        if !app.panel.touch {
            return Err(Refusal(StatusCode::CONFLICT, "no-touch", None));
        }
        let saved = app.panel.set_live(on);
        saved.map_err(|_| Refusal::from(Denied::Storage))?;
        who.log(if on {
            "allows the picture of the computer on the screen of the device"
        } else {
            "removes the picture of the computer from the screen of the device"
        });
    }
    if let Some(on) = b.power_buttons {
        if !app.panel.can_press {
            return Err(Refusal(StatusCode::CONFLICT, "no-touch", None));
        }
        let saved = app.panel.allow_press(on);
        saved.map_err(|_| Refusal::from(Denied::Storage))?;
        who.log(if on {
            "allows the power buttons on the screen of the device"
        } else {
            "removes the power buttons from the screen of the device"
        });
    }
    if b.on {
        app.panel.turn_on();
        who.log("turns the screen of the device on");
    }
    let Some(dark) = dark else {
        return Ok(Json(json!({})).into_response());
    };
    app.panel
        .set(dark)
        .map_err(|_| Refusal::from(Denied::Storage))?;
    who.log(&match dark {
        Dark::Never => "keeps the screen of the device on".to_owned(),
        d => format!(
            "turns the screen of the device off after {} min",
            d.minutes()
        ),
    });
    Ok(Json(json!({})).into_response())
}

/// Whether the mouse moves a little while nobody uses it.
async fn show_mouse(State(app): State<Arc<App>>, _: SignedIn) -> Json<Value> {
    Json(json!({ "wiggle": app.wiggle.is_on() }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewMouse {
    wiggle: bool,
}

async fn new_mouse(
    State(app): State<Arc<App>>,
    who: SignedIn,
    Given(b): Given<NewMouse>,
) -> Result<Response, Refusal> {
    let saved = app.wiggle.set(b.wiggle);
    saved.map_err(|_| Refusal::from(Denied::Storage))?;
    who.log(if b.wiggle {
        "lets the mouse move a little while nobody uses the computer"
    } else {
        "lets the mouse rest while nobody uses the computer"
    });
    Ok(Json(json!({})).into_response())
}

/// The clock of the device, and who sets it.
fn time_of(app: &App) -> Value {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let now = now.unwrap_or_default().as_millis() as u64;
    let state = app.system.state();
    let Some((s, how)) = state.as_ref().and_then(|s| Some((s, s.time.as_ref()?))) else {
        return json!({ "now": now, "possible": false });
    };
    json!({
        "now": now,
        "possible": true,
        "automatic": s.clock.automatic,
        "servers": s.clock.servers(),
        "dhcp": s.clock.dhcp,
        "default": [clock::DEFAULT],
        "state": how.step.word(),
        "checked": how.checked,
        "server": how.server,
    })
}

async fn show_time(State(app): State<Arc<App>>, _: SignedIn) -> Response {
    Json(time_of(&app)).into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewTime {
    automatic: bool,
    /// Empty: the default.
    servers: Vec<String>,
    /// Without it, as it was.
    #[serde(default)]
    dhcp: Option<bool>,
}

async fn new_time(
    State(app): State<Arc<App>>,
    who: SignedIn,
    Given(b): Given<NewTime>,
) -> Result<Response, Refusal> {
    // Without a word from the system nobody would hear that it does not know these settings.
    let before = app.system.state().filter(|s| s.time.is_some());
    let before = before.ok_or(Refusal(StatusCode::CONFLICT, "no-time", None))?;
    let settings = clock::Settings::new(b.automatic, &b.servers);
    let mut settings = settings.ok_or(Refusal(
        StatusCode::UNPROCESSABLE_ENTITY,
        "time-server",
        None,
    ))?;
    settings.dhcp = b.dhcp.unwrap_or(before.clock.dhcp);
    // It goes on when the browser does not wait for it.
    let a = app.clone();
    let work = async move {
        let mut turn = a.system.turn().await;
        who.still()?;
        who.log("changes who sets the clock");
        turn.ask(gluur_core::system::Change::Clock(settings))
            .await
            .map_err(no_system)
    };
    tokio::spawn(work).await.map_err(|_| Denied::Busy)??;
    Ok(Json(time_of(&app)).into_response())
}

/// The browser says its time at a login, in milliseconds since 1970.
const NOW: &str = "x-gluur-now";
/// So far apart the clocks may be, in milliseconds.
const CLOCKS_APART: i64 = 60_000;

fn millis() -> i64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.unwrap_or_default().as_millis() as i64
}

/// So much later it is in the browser than here. Taken before the password is checked, because that takes a moment.
fn browser_ahead(headers: &HeaderMap) -> Option<i64> {
    let theirs: i64 = headers.get(NOW)?.to_str().ok()?.parse().ok()?;
    theirs.checked_sub(millis()).filter(|_| theirs > 0)
}

/// An administrator logged in: the system gets the time of the browser, unless a time server has set the clock.
fn take_time(app: &Arc<App>, who: &SignedIn, ahead: Option<i64>) {
    let apart = ahead.filter(|a| a.unsigned_abs() > CLOCKS_APART.unsigned_abs());
    let (Some(ahead), true) = (apart, who.may(ADMINISTRATOR)) else {
        return;
    };
    // Without a word from the system nobody knows about the clock. `browser` is what it says about a time that came from here.
    let status = app.system.state().and_then(|s| s.time);
    let right =
        |t: &clock::Status| t.step == clock::Step::Synced && t.server.as_deref() != Some("browser");
    if status.as_ref().is_none_or(right) {
        return;
    }
    let Ok(seconds) = u64::try_from((millis().saturating_add(ahead)) / 1000) else {
        return;
    };
    let a = app.clone();
    // The login does not wait for the system.
    tokio::spawn(async move {
        let mut turn = a.system.turn().await;
        let _ = turn.ask(gluur_core::system::Change::Now(seconds)).await;
    });
}

/// The card as a USB drive for the computer at the USB port.
fn drive_of(app: &App) -> Value {
    match app.system.state().and_then(|s| s.drive) {
        Some(minutes) => json!({ "possible": true, "minutes": minutes }),
        None => json!({ "possible": false }),
    }
}

fn no_drive() -> Refusal {
    Refusal(StatusCode::CONFLICT, "no-drive", None)
}

async fn show_drive(State(app): State<Arc<App>>, _: SignedIn) -> Response {
    Json(drive_of(&app)).into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DriveTime {
    minutes: u8,
}

async fn new_drive_time(
    State(app): State<Arc<App>>,
    who: SignedIn,
    Given(b): Given<DriveTime>,
) -> Result<Response, Refusal> {
    app.system
        .state()
        .and_then(|s| s.drive)
        .ok_or_else(no_drive)?;
    if !usb_drive::MINUTES.contains(&b.minutes) {
        return Err(Refusal(StatusCode::UNPROCESSABLE_ENTITY, "form", None));
    }
    let a = app.clone();
    let work = async move {
        let mut turn = a.system.turn().await;
        who.still()?;
        who.log("changes when an unused USB drive closes");
        turn.ask(gluur_core::system::Change::DriveMinutes(b.minutes))
            .await
            .map_err(no_system)
    };
    tokio::spawn(work).await.map_err(|_| Denied::Busy)??;
    // The system may say it a moment later.
    Ok(Json(json!({ "possible": true, "minutes": b.minutes })).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OpenDrive {
    password: String,
}

async fn open_drive(
    State(app): State<Arc<App>>,
    who: SignedIn,
    ends: Ends,
    Given(b): Given<OpenDrive>,
) -> Result<Response, Refusal> {
    app.system
        .state()
        .and_then(|s| s.drive)
        .ok_or_else(no_drive)?;
    app.auth.check(ends.remote.ip(), &who, b.password).await?;
    // The system would not do it then, and only its log would say so.
    if app.updates.is_busy() {
        let why = if app.updates.is_on_trial() {
            "trial"
        } else {
            "busy"
        };
        return Err(Refusal(StatusCode::CONFLICT, why, None));
    }
    let a = app.clone();
    let work = async move {
        let mut turn = a.system.turn().await;
        who.still()?;
        who.log("restarts the device with the card as a USB drive");
        turn.ask(gluur_core::system::Change::DriveOpen)
            .await
            .map_err(no_system)
    };
    tokio::spawn(work).await.map_err(|_| Denied::Busy)??;
    Ok(Json(json!({})).into_response())
}

/// How fast our USB device is for the computer.
fn usb_speed_of(app: &App) -> Value {
    match app.usb_speed.state() {
        Some(s) => {
            json!({ "possible": true, "automatic": s.automatic, "speed": s.chosen.name(), "mbit": s.now })
        }
        None => json!({ "possible": false }),
    }
}

async fn show_usb_speed(State(app): State<Arc<App>>, _: SignedIn) -> Response {
    Json(usb_speed_of(&app)).into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewUsbSpeed {
    speed: String,
}

async fn new_usb_speed(
    State(app): State<Arc<App>>,
    who: SignedIn,
    Given(b): Given<NewUsbSpeed>,
) -> Result<Response, Refusal> {
    let now = app.usb_speed.state();
    let now = now.ok_or(Refusal(StatusCode::CONFLICT, "no-usb-speed", None))?;
    let speed = Speed::from_name(&b.speed).filter(|s| *s != Speed::Automatic || now.automatic);
    let speed = speed.ok_or(Refusal(StatusCode::UNPROCESSABLE_ENTITY, "request", None))?;
    who.log(&format!(
        "chooses the speed of the USB device: {}",
        speed.name()
    ));
    // It goes on when the browser does not wait for it.
    let a = app.clone();
    let work = async move { a.usb_speed.choose(speed).await };
    let done = tokio::spawn(work).await.map_err(|_| Denied::Busy)?;
    done.map_err(|_| Refusal(StatusCode::BAD_GATEWAY, "system", None))?;
    Ok(Json(usb_speed_of(&app)).into_response())
}

/// The memory card of a device that starts from other storage.
fn card_of(app: &App) -> Value {
    let Some(c) = app.system.state().and_then(|s| s.card) else {
        return json!({ "possible": false });
    };
    json!({
        "possible": true,
        "on": c.on.word(),
        "slot": c.slot.word(),
        "id": c.id.as_ref().map(card::Id::text),
        "size": u64::from(c.megabytes) << 20,
        "contents": c.contents,
        "unseen": c.unseen,
    })
}

async fn show_card(State(app): State<Arc<App>>, _: SignedIn) -> Response {
    Json(card_of(&app)).into_response()
}

async fn show_hostname(State(app): State<Arc<App>>, who: SignedIn) -> Response {
    Json(hostname::show(&app, &who.user)).into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CardWish {
    /// Erase this card, and restart. Without it: only restart, so that the device looks for its images again.
    erase: Option<String>,
    /// Only for erasing. A passkey is not enough for this.
    password: Option<String>,
}

async fn change_card(
    State(app): State<Arc<App>>,
    who: SignedIn,
    ends: Ends,
    Given(b): Given<CardWish>,
) -> Result<Response, Refusal> {
    // What the page showed can be about another card by now.
    let other = || Refusal(StatusCode::CONFLICT, "other-card", None);
    let now = app.system.state().and_then(|s| s.card).ok_or_else(other)?;
    let wish = match b.erase {
        Some(id) => {
            let id = card::Id::read(&id).filter(|id| now.can_erase(id));
            card::Wish::Erase(id.ok_or_else(other)?)
        }
        None if now.needs_restart() => card::Wish::Restart,
        None => return Err(other()),
    };
    if matches!(wish, card::Wish::Erase(_)) {
        let password = b.password.unwrap_or_default();
        app.auth.check(ends.remote.ip(), &who, password).await?;
    }
    let a = app.clone();
    let work = async move {
        let mut turn = a.system.turn().await;
        who.still()?;
        who.log(match wish {
            card::Wish::Erase(_) => "erases the memory card",
            card::Wish::Restart => "restarts the device for the memory card",
        });
        turn.ask(gluur_core::system::Change::Card(wish))
            .await
            .map_err(no_system)
    };
    tokio::spawn(work).await.map_err(|_| Denied::Busy)??;
    Ok(Json(card_of(&app)).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewHostname {
    /// Empty: the one that the device has by itself.
    name: String,
    /// A passkey is not enough: it may belong to the name that ends.
    password: String,
}

async fn new_hostname(
    State(app): State<Arc<App>>,
    who: SignedIn,
    ends: Ends,
    Given(b): Given<NewHostname>,
) -> Result<Response, Refusal> {
    if !hostname::is_possible(&app) {
        return Err(Refusal(StatusCode::CONFLICT, "no-hostname", None));
    }
    let name = match &b.name[..] {
        "" => None,
        n => Some(Hostname::new(n).ok_or(Refusal(
            StatusCode::UNPROCESSABLE_ENTITY,
            "hostname",
            None,
        ))?),
    };
    app.auth.check(ends.remote.ip(), &who, b.password).await?;
    // It goes on when the browser does not wait for it.
    let (a, w) = (app.clone(), who.clone());
    let work = async move {
        w.log(&match &name {
            Some(n) => format!("calls the device {}", n.name()),
            None => "takes the chosen name away from the device".to_owned(),
        });
        hostname::change(&a, name).await.map_err(no_system)
    };
    tokio::spawn(work).await.map_err(|_| Denied::Busy)??;
    Ok(Json(hostname::show(&app, &who.user)).into_response())
}

async fn show_reset(State(app): State<Arc<App>>, _: SignedIn) -> Response {
    let state = app.system.state();
    let (possible, unfinished) = state.map_or((false, false), |s| (s.can_reset, s.unfinished));
    Json(json!({ "possible": possible, "unfinished": unfinished })).into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reset {
    /// Also the images for the virtual drive. It must be there, so that nobody loses them by mistake.
    images: bool,
    /// A passkey is not enough for this.
    password: String,
}

/// Erases all settings, and restarts the device. See notes/reset.md.
async fn erase_settings(
    State(app): State<Arc<App>>,
    who: SignedIn,
    ends: Ends,
    Given(b): Given<Reset>,
) -> Result<Response, Refusal> {
    if app.system.state().is_none_or(|s| !s.can_reset) {
        return Err(Refusal(StatusCode::CONFLICT, "no-reset", None));
    }
    app.auth.check(ends.remote.ip(), &who, b.password).await?;
    // A restart now would bring the version or the system before, and perhaps that one does not know this.
    if app.updates.is_on_trial() {
        return Err(Refusal(StatusCode::CONFLICT, "trial", None));
    }
    let a = app.clone();
    let work = async move {
        let mut turn = a.system.turn().await;
        who.still()?;
        who.log(if b.images {
            "erases all settings and all images of this device"
        } else {
            "erases all settings of this device"
        });
        turn.ask(gluur_core::system::Change::Reset { images: b.images })
            .await
            .map_err(no_system)
    };
    tokio::spawn(work).await.map_err(|_| Denied::Busy)??;
    Ok(Json(json!({})).into_response())
}

fn no_ssh() -> Refusal {
    Refusal(StatusCode::CONFLICT, "no-ssh", None)
}

/// The system did not do it, or did not answer.
fn no_system(_: system::Failed) -> Refusal {
    Refusal(StatusCode::BAD_GATEWAY, "system", None)
}

/// As `ssh-keygen -l` shows it.
fn print(key: &Key) -> String {
    let sum = BASE64_STANDARD_NO_PAD.encode(Sha256::digest(key.data()));
    format!("SHA256:{sum}")
}

fn state_of(app: &App, who: &SignedIn, site: Option<&Site>) -> Result<Value, Refusal> {
    if !app.system.is_possible() {
        return Ok(json!({ "possible": false }));
    }
    let state = app.system.state().ok_or(Denied::Busy)?;
    let first = app.auth.first();
    let passkeys = app.auth.passkeys(who);
    Ok(json!({
        "possible": true,
        "on": state.ssh,
        "keys": state.has_key(),
        "builtIn": state.built_in,
        "damaged": state.damaged,
        "list": state.keys.iter().map(|k| json!({ "name": k.name(), "kind": k.kind(), "print": print(k) })).collect::<Vec<_>>(),
        "root": state.root.is_some(),
        "works": state.works,
        "first": first.map(|(id, name)| json!({ "me": id == who.user, "name": name })),
        "passkey": site.is_some_and(|s| passkeys.iter().any(|p| p.site == s.name)),
    }))
}

fn show_state(app: &App, who: &SignedIn, site: Option<&Site>) -> Result<Response, Refusal> {
    Ok(Json(state_of(app, who, site)?).into_response())
}

async fn show_ssh(
    State(app): State<Arc<App>>,
    who: SignedIn,
    headers: HeaderMap,
) -> Result<Response, Refusal> {
    show_state(&app, &who, site(&headers).as_ref())
}

async fn confirm_question(
    State(app): State<Arc<App>>,
    who: SignedIn,
    _: Site,
) -> Result<Response, Refusal> {
    if !app.system.is_possible() {
        return Err(no_ssh());
    }
    Ok(Json(json!({ "question": app.auth.confirm_question(&who) })).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SwitchSsh {
    on: bool,
    /// One of these two, and only to turn it on: the other way must be quick.
    #[serde(default)]
    password: Option<String>,
    #[serde(default)]
    passkey: Option<Answer>,
}

/// The own password or an own passkey once more.
async fn confirm(
    app: &App,
    ip: IpAddr,
    who: &SignedIn,
    site: Option<&Site>,
    with: (Option<String>, Option<Answer>),
) -> Result<(), Refusal> {
    match with {
        (Some(password), None) => {
            app.auth.check(ip, who, password.clone()).await?;
            // As at a login: this may be the first time that we see it.
            app.auth.give_root(&who.user, password).await;
        }
        (None, Some(answer)) => {
            let site = site.ok_or(Denied::Name)?;
            app.auth.confirm(ip, who, &answer, site)?;
        }
        _ => return Err(Denied::Wrong.into()),
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewKeys {
    /// Lines as in `authorized_keys`.
    text: String,
    /// For one key alone, in place of the comment in it.
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    password: Option<String>,
    #[serde(default)]
    passkey: Option<Answer>,
}

/// A line of the text is wrong. It does not say what is in it.
fn bad_key(line: usize, why: &str) -> Response {
    let body = json!({ "error": "key", "line": line, "why": why });
    (StatusCode::UNPROCESSABLE_ENTITY, Json(body)).into_response()
}

async fn add_keys(
    State(app): State<Arc<App>>,
    who: SignedIn,
    ends: Ends,
    headers: HeaderMap,
    Given(b): Given<NewKeys>,
) -> Result<Response, Refusal> {
    if !app.system.is_possible() {
        return Err(no_ssh());
    }
    // Before the password is checked, so that nobody has to type it twice for a mistake here.
    let keys = match ssh::read_new(b.text.trim_start_matches('\u{feff}')) {
        Ok(keys) => keys,
        Err(w) => return Ok(bad_key(w.line, w.why.word())),
    };
    if keys.is_empty() {
        return Ok(bad_key(0, "none"));
    }
    let name = b.name.unwrap_or_default();
    if keys.len() > 1 && !name.trim().is_empty() {
        return Ok(bad_key(0, "title"));
    }
    let keys: Vec<Key> = keys.into_iter().map(|k| k.named(&name)).collect();
    let site = site(&headers);
    let how = (b.password, b.passkey);
    confirm(&app, ends.remote.ip(), &who, site.as_ref(), how).await?;
    let (a, w) = (app.clone(), who.clone());
    let work = async move {
        let mut turn = a.system.turn().await;
        w.still()?;
        let there = a.system.state().ok_or(Denied::Busy)?.keys;
        let known = |k: &Key| there.iter().find(|t| t.is_same(k));
        // Those that are there already, by the names that they have in the list.
        let old: Vec<_> = keys
            .iter()
            .filter_map(known)
            .map(|k| json!({ "name": k.name(), "print": print(k) }))
            .collect();
        let mut new: Vec<Key> = Vec::new();
        for k in keys {
            if known(&k).is_none() && !new.iter().any(|n| n.is_same(&k)) {
                new.push(k);
            }
        }
        if there.len() + new.len() > ssh::KEYS_MAX {
            return Ok(Err(bad_key(0, "many")));
        }
        let added = new.len();
        if added > 0 {
            for k in &new {
                w.log(&format!("adds a key for SSH: {} {}", k.kind(), print(k)));
            }
            turn.ask(gluur_core::system::Change::Add(new))
                .await
                .map_err(no_system)?;
        }
        Ok::<_, Refusal>(Ok(json!({ "added": added, "old": old })))
    };
    match tokio::spawn(work).await.map_err(|_| Denied::Busy)?? {
        Ok(done) => {
            let mut r = state_of(&app, &who, site.as_ref())?;
            r["done"] = done;
            Ok(Json(r).into_response())
        }
        Err(refused) => Ok(refused),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OldKey {
    /// The fingerprint.
    print: String,
    #[serde(default)]
    password: Option<String>,
    #[serde(default)]
    passkey: Option<Answer>,
}

async fn remove_key(
    State(app): State<Arc<App>>,
    who: SignedIn,
    ends: Ends,
    headers: HeaderMap,
    Given(b): Given<OldKey>,
) -> Result<Response, Refusal> {
    if !app.system.is_possible() {
        return Err(no_ssh());
    }
    let site = site(&headers);
    let how = (b.password, b.passkey);
    confirm(&app, ends.remote.ip(), &who, site.as_ref(), how).await?;
    let (a, w) = (app.clone(), who.clone());
    let work = async move {
        let mut turn = a.system.turn().await;
        w.still()?;
        // A password that came with this request counts too.
        turn.settle(&a).await.map_err(no_system)?;
        let keys = a.system.state().ok_or(Denied::Busy)?.keys;
        let key = keys.into_iter().find(|k| print(k) == b.print);
        let key = key.ok_or(Denied::Gone)?;
        w.log(&format!(
            "removes a key for SSH: {} {}",
            key.kind(),
            b.print
        ));
        turn.remove_key(key).await.map_err(no_system)
    };
    tokio::spawn(work).await.map_err(|_| Denied::Busy)??;
    show_state(&app, &who, site.as_ref())
}

async fn switch_ssh(
    State(app): State<Arc<App>>,
    who: SignedIn,
    ends: Ends,
    headers: HeaderMap,
    Given(b): Given<SwitchSsh>,
) -> Result<Response, Refusal> {
    if !app.system.is_possible() {
        return Err(no_ssh());
    }
    let (ip, site) = (ends.remote.ip(), site(&headers));
    if b.on {
        confirm(&app, ip, &who, site.as_ref(), (b.password, b.passkey)).await?;
    }
    // It goes on when the browser does not wait for it.
    let (a, w) = (app.clone(), who.clone());
    let work = async move {
        let mut turn = a.system.turn().await;
        w.still()?;
        if b.on {
            turn.settle(&a).await.map_err(no_system)?;
            let state = a.system.state().ok_or(Denied::Busy)?;
            if state.root.is_none() && !state.has_key() {
                return Err(Refusal(StatusCode::CONFLICT, "ssh-nobody", None));
            }
            w.still()?;
        }
        w.log(if b.on {
            "turns SSH on"
        } else {
            "turns SSH off"
        });
        turn.ssh(b.on).await.map_err(no_system)
    };
    tokio::spawn(work).await.map_err(|_| Denied::Busy)??;
    show_state(&app, &who, site.as_ref())
}

/// Whoever asks becomes the first administrator, because there is none any more.
async fn take_root(
    State(app): State<Arc<App>>,
    who: SignedIn,
    ends: Ends,
    headers: HeaderMap,
    Given(b): Given<Password>,
) -> Result<Response, Refusal> {
    if !app.system.is_possible() {
        return Err(no_ssh());
    }
    app.auth
        .take_root(ends.remote.ip(), &who, b.password)
        .await?;
    who.log("is the first administrator now, so root gets the same password");
    app.system
        .turn()
        .await
        .settle(&app)
        .await
        .map_err(no_system)?;
    show_state(&app, &who, site(&headers).as_ref())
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
    who: SignedIn,
    ends: Ends,
    Given(b): Given<network::New>,
) -> Result<Response, Refusal> {
    let ip = ends.remote.ip();
    let (password, settings) = b.split();
    app.auth.check(ip, &who, password).await?;
    // The role checks it again, but it would close the link to a web role that sends nonsense.
    if !settings.is_possible() {
        return Err(Refusal(StatusCode::UNPROCESSABLE_ENTITY, "network", None));
    }
    let answer = ask_net(&app, ToNet::Try(settings)).await?;
    who.log(&format!(
        "tries new network settings from {}",
        ip.to_canonical()
    ));
    Ok(answer)
}

async fn scan_network(State(app): State<Arc<App>>, who: SignedIn) -> Result<Response, Refusal> {
    let answer = ask_net(&app, ToNet::Scan).await?;
    who.log("looked for wireless networks");
    Ok(answer)
}

/// Who comes here has reached the device with the new settings. The net role refuses it before they are in use.
async fn keep_network(State(app): State<Arc<App>>, who: SignedIn) -> Result<Response, Refusal> {
    let answer = ask_net(&app, ToNet::Keep).await?;
    who.log("keeps the new network settings");
    Ok(answer)
}

async fn sessions(State(app): State<Arc<App>>, who: SignedIn) -> Json<Vec<SessionInfo>> {
    Json(app.auth.list(&who))
}

async fn end_session(
    State(app): State<Arc<App>>,
    who: SignedIn,
    Path(id): Path<String>,
) -> Result<Response, Refusal> {
    if app.auth.end(&who.user, &id) {
        Ok(Json(json!({})).into_response())
    } else {
        Err(Refusal(StatusCode::NOT_FOUND, "gone", None))
    }
}

async fn users(State(app): State<Arc<App>>, who: SignedIn) -> Result<Json<Vec<UserInfo>>, Refusal> {
    Ok(Json(app.auth.users(&who)?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewUser {
    name: String,
    rights: Rights,
    /// The password of the new user.
    secret: String,
    /// The password of whoever asks.
    password: String,
}

async fn new_user(
    State(app): State<Arc<App>>,
    who: SignedIn,
    ends: Ends,
    Given(b): Given<NewUser>,
) -> Result<Response, Refusal> {
    let ip = ends.remote.ip();
    app.auth.check(ip, &who, b.password).await?;
    let added = app.auth.add_user(ip, &who, &b.name, b.rights, b.secret);
    added.await?;
    let rights = b.rights.complete().names().join(", ");
    who.log(&format!("adds the user {:?}: {rights}", b.name.trim()));
    Ok(Json(json!({})).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChangeUser {
    change: Change,
    password: String,
}

async fn change_user(
    State(app): State<Arc<App>>,
    who: SignedIn,
    ends: Ends,
    Path(id): Path<String>,
    Given(b): Given<ChangeUser>,
) -> Result<Response, Refusal> {
    let ip = ends.remote.ip();
    app.auth.check(ip, &who, b.password).await?;
    let what = b.change.to_string();
    let name = app.auth.change_user(ip, &who, &id, b.change).await?;
    who.log(&format!("changes the user {name:?}: {what}"));
    Ok(Json(json!({})).into_response())
}

async fn delete_user(
    State(app): State<Arc<App>>,
    who: SignedIn,
    ends: Ends,
    Path(id): Path<String>,
    Given(b): Given<Password>,
) -> Result<Response, Refusal> {
    app.auth.check(ends.remote.ip(), &who, b.password).await?;
    let name = app.auth.delete_user(&who, &id)?;
    who.log(&format!("deletes the user {name:?}"));
    Ok(Json(json!({})).into_response())
}

async fn images(State(app): State<Arc<App>>, _: SignedIn) -> Result<Response, Refusal> {
    Ok(Json(app.images.list().await?).into_response())
}

async fn new_image(
    State(app): State<Arc<App>>,
    _: SignedIn,
    Given(b): Given<NewImage>,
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
    who: SignedIn,
    Path(name): Path<String>,
) -> Result<Response, Refusal> {
    let drive = app.desk.borrow().drive.clone();
    let inserted = drive.and_then(|d| d.inserted);
    if inserted.is_some_and(|(i, _)| i.name() == name) {
        return Err(Problem::Inserted.into());
    }
    who.log(&format!("deletes the image {name:?}"));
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
    let crowd = Arc::<Crowd>::default();
    let turns = Arc::new(Semaphore::new(1));
    loop {
        let (socket, remote) = match listener.accept().await {
            Ok(c) => c,
            Err(_) => {
                // Out of files or memory: wait a little instead of trying as fast as we can.
                sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let (tls, router) = (certificate.tls(), router.clone());
        let turns = turns.clone();
        let (place, go) = crowd.enter(remote.ip());
        tokio::spawn(async move {
            tokio::select! {
                () = connection(socket, remote, tls, router, &turns, place) => {}
                _ = go => {}
            }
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
    tls: cert::Tls,
    router: Router,
    turns: &Semaphore,
    place: Arc<Place>,
) {
    let Ok(local) = socket.local_addr() else {
        return;
    };
    let _ = socket.set_nodelay(true);
    // Data for a slow page waits with us, where old pictures can still be thrown away, and not in the kernel.
    let _ = socket2::SockRef::from(&socket).set_tcp_notsent_lowat(UNSENT);
    let handshake = async {
        let start = LazyConfigAcceptor::new(Default::default(), socket).await?;
        let config = tls.for_client(&start.client_hello());
        start.into_stream(config).await
    };
    let Ok(Ok(mut stream)) = timeout(HANDSHAKE, in_turn(turns, handshake)).await else {
        return;
    };
    // An ACME server has seen the proof. Nothing is said over such a connection.
    if stream.get_ref().1.alpn_protocol() == Some(cert::PROOF) {
        let _ = timeout(GRACE, stream.shutdown()).await;
        return;
    }
    let ends = Ends { remote, local };
    let service = router
        .layer(axum::Extension(ends))
        .layer(axum::Extension(place.clone()));
    let http = hyper::server::conn::http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(HEADERS)
        // Some clients close their side before they read the answer.
        .half_close(true)
        .max_buf_size(16 * 1024)
        .serve_connection(TokioIo::new(stream), TowerToHyperService::new(service))
        .with_upgrades();
    let mut http = pin!(http);
    tokio::select! {
        _ = http.as_mut() => return,
        () = place.too_long() => http.as_mut().graceful_shutdown(),
    }
    let _ = timeout(GRACE, http).await;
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

    #[test]
    fn gzip_is_only_for_who_takes_it() {
        for yes in [
            "gzip",
            "GZip",
            "x-gzip",
            "gzip, deflate, br, zstd",
            "br;q=1.0, gzip;q=0.001",
            "*",
            "br, *;q=0.5",
            "*;q=0, gzip",
        ] {
            assert!(accepts_gzip(&headers(&[("accept-encoding", yes)])), "{yes}");
        }
        for no in [
            "",
            "identity",
            "br, deflate",
            "gzip;q=0",
            "gzip; q=0.000",
            "gzip;q=0, *",
            "*, gzip;q=0",
            "*;q=0",
            "gzip;q=yes",
            "gzipped",
        ] {
            assert!(!accepts_gzip(&headers(&[("accept-encoding", no)])), "{no}");
        }
        assert!(!accepts_gzip(&headers(&[])));
        assert!(accepts_gzip(&headers(&[
            ("accept-encoding", "br"),
            ("accept-encoding", "gzip")
        ])));
    }

    #[test]
    fn the_page_is_one_script() {
        let paths: Vec<&str> = ASSETS.iter().map(|a| a.path).collect();
        assert_eq!(
            paths,
            [
                "/",
                "/style.css",
                "/app.js",
                "/icon.svg",
                "/icon-small.svg",
                "/wordmark.svg"
            ]
        );
        let script = std::str::from_utf8(built!("app.js")).unwrap();
        // Neither of another file, nor later: `import{a}from"./b.js"`, `import"./b.js"`, `import("./b.js")`.
        for other in ["import{", "import\"", "import(", "import*", "from\"./"] {
            assert!(!script.contains(other), "{other}");
        }
        // The single modules are only in builds for tests.
        assert!(SOURCES.iter().all(|a| a.path.starts_with("/source/")));
        assert_eq!(SOURCES.is_empty(), !cfg!(debug_assertions));
    }
}
