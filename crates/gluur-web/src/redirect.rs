//! Plain HTTP, normally on port 80: it only says where the page is, over HTTPS. There is nothing else here, no page, no login and no cookie.
//!
//! [`answer`] is the one place that decides about a request. The check of an ACME server (HTTP-01) could be answered there too.

use std::collections::HashMap;
use std::convert::Infallible;
use std::io;
use std::net::{IpAddr, Ipv6Addr};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use hyper::body::Incoming;
use hyper::header::{CACHE_CONTROL, HOST, HeaderValue, LOCATION};
use hyper::{HeaderMap, Request, Response, StatusCode, Uri};
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tokio::time::{sleep, timeout};

use crate::auth::one_home;

/// Open connections. They have places of their own, so that they never take one from the page.
const CONNECTIONS: usize = 16;
/// Of these for one address (IPv6: one /64), so that a second one always gets in. A connection is here for one short answer only, so this is
/// plenty for a few browsers behind one proxy or NAT.
const EACH: usize = 8;

/// How many connections each address has open. It has no more entries than there are connections.
#[derive(Default, Clone)]
struct Addresses(Arc<Mutex<HashMap<IpAddr, usize>>>);

/// One connection of an address. It no longer counts when this is dropped.
struct From {
    all: Addresses,
    home: IpAddr,
}

impl Addresses {
    fn inner(&self) -> MutexGuard<'_, HashMap<IpAddr, usize>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `None`: this address has enough.
    fn enter(&self, address: IpAddr) -> Option<From> {
        let home = one_home(address);
        let mut inner = self.inner();
        let open = inner.entry(home).or_default();
        (*open < EACH).then(|| {
            *open += 1;
            From {
                all: self.clone(),
                home,
            }
        })
    }
}

impl Drop for From {
    fn drop(&mut self) {
        let mut inner = self.all.inner();
        if let Some(open) = inner.get_mut(&self.home) {
            *open -= 1;
            if *open == 0 {
                inner.remove(&self.home);
            }
        }
    }
}
/// For a whole connection, which is one request and one answer.
const TIME: Duration = Duration::from_secs(10);

/// Accepts connections for ever. `https`: the port of the page.
pub async fn serve(listener: TcpListener, https: u16) -> io::Result<()> {
    let places = Arc::new(Semaphore::new(CONNECTIONS));
    let addresses = Addresses::default();
    loop {
        let place = places.clone().acquire_owned().await;
        let place = place.map_err(io::Error::other)?;
        let Ok((socket, remote)) = listener.accept().await else {
            // As for the page: wait a little when there are no files or memory left.
            sleep(Duration::from_millis(100)).await;
            continue;
        };
        // Closed at once, and its place is free again.
        let Some(from) = addresses.enter(remote.ip()) else {
            continue;
        };
        tokio::spawn(async move {
            let _place = (place, from);
            let service = hyper::service::service_fn(move |r: Request<Incoming>| async move {
                Ok::<_, Infallible>(answer(r.uri(), r.headers(), https))
            });
            let connection = hyper::server::conn::http1::Builder::new()
                .timer(TokioTimer::new())
                .keep_alive(false)
                // Some clients close their side before they read the answer. `TIME` ends what is left.
                .half_close(true)
                .max_buf_size(16 * 1024)
                .serve_connection(TokioIo::new(socket), service);
            let _ = timeout(TIME, connection).await;
        });
    }
}

/// 307 and not 301 or 308: browsers remember those, and then a wrong port would stay for good.
fn answer(uri: &Uri, headers: &HeaderMap, https: u16) -> Response<String> {
    let mut answer = Response::new(String::new());
    let to = target(uri, headers, https).and_then(|t| HeaderValue::try_from(t).ok());
    *answer.status_mut() = match to {
        Some(to) => {
            answer.headers_mut().insert(LOCATION, to);
            StatusCode::TEMPORARY_REDIRECT
        }
        None => StatusCode::BAD_REQUEST,
    };
    let headers = answer.headers_mut();
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    answer
}

fn target(uri: &Uri, headers: &HeaderMap, https: u16) -> Option<String> {
    let mut hosts = headers.get_all(HOST).iter();
    let host = name(hosts.next()?.to_str().ok()?)?;
    let path = uri.path_and_query()?.as_str();
    if hosts.next().is_some() || !path.starts_with('/') {
        return None;
    }
    let port = match https {
        443 => String::new(),
        p => format!(":{p}"),
    };
    Some(format!("https://{host}{port}{path}"))
}

/// The host without its port, if it can be a name or an address.
fn name(host: &str) -> Option<&str> {
    let end = match host.strip_prefix('[') {
        Some(rest) => {
            let (address, _) = rest.split_once(']')?;
            address.parse::<Ipv6Addr>().ok()?;
            address.len() + 2
        }
        None => host.find(':').unwrap_or(host.len()),
    };
    let (name, port) = host.split_at(end);
    let good_port = port.is_empty() || port[1..].parse::<u16>().is_ok() && port.starts_with(':');
    // An address of IPv4 looks like a name too.
    let good_name = name.starts_with('[')
        || name.len() <= 253
            && name.trim_end_matches('.').split('.').all(|part| {
                let signs = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'_';
                (1..=63).contains(&part.len()) && part.bytes().all(signs)
            });
    (good_port && good_name).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(hosts: &[&str], uri: &str, https: u16) -> (u16, String) {
        let mut h = HeaderMap::new();
        for host in hosts {
            h.append(HOST, HeaderValue::from_str(host).unwrap());
        }
        let r = answer(&uri.parse().unwrap(), &h, https);
        assert!(r.body().is_empty());
        let to = r.headers().get(LOCATION);
        let to = to.map_or("", |t| t.to_str().unwrap());
        (r.status().as_u16(), to.to_owned())
    }

    #[test]
    fn one_address_has_only_some_places() {
        let all = Addresses::default();
        let v6 = |n: u16| IpAddr::from([0x2001, 0xdb8, 0, 0, 0, 0, 0, n]);
        let mut many: Vec<_> = (0..EACH as u16).map(|n| all.enter(v6(n))).collect();
        assert!(many.iter().all(Option::is_some) && all.enter(v6(100)).is_none());
        assert!(all.enter([192, 0, 2, 1].into()).is_some());
        many.pop();
        assert!(all.enter(v6(100)).is_some());
        drop(many);
        assert!(all.inner().is_empty());
    }

    #[test]
    fn it_leads_to_the_same_place_over_https() {
        for (host, uri, https, to) in [
            ("gluur.local", "/", 443, "https://gluur.local/"),
            ("gluur.local:80", "/", 443, "https://gluur.local/"),
            (
                "192.0.2.7",
                "/a/b?c=d&e=%20",
                443,
                "https://192.0.2.7/a/b?c=d&e=%20",
            ),
            ("[2001:db8::7]:80", "/", 8443, "https://[2001:db8::7]:8443/"),
            (
                "kvm",
                "//evil.example/",
                8443,
                "https://kvm:8443//evil.example/",
            ),
            ("kvm", "http://evil.example/x", 443, "https://kvm/x"),
        ] {
            assert_eq!(ask(&[host], uri, https), (307, to.to_owned()));
        }
    }

    #[test]
    fn a_host_that_can_be_none_gets_no_answer() {
        for host in [
            "",
            ":80",
            ".",
            "a..b",
            "a b",
            "a/b",
            "a@b",
            "a?b",
            "a:x",
            "a:80:80",
            "a:99999",
            "[::1",
            "[x]",
            "[::1]x",
            "2001:db8::7",
            &"a".repeat(64),
            &"a.".repeat(200),
        ] {
            assert_eq!(ask(&[host], "/", 443), (400, String::new()), "{host}");
        }
        assert_eq!(ask(&[], "/", 443).0, 400);
        assert_eq!(ask(&["a", "b"], "/", 443).0, 400);
        assert_eq!(ask(&["a"], "*", 443).0, 400);
        assert_eq!(ask(&["a"], "a:443", 443).0, 400);
    }
}
