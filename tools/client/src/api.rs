//! One request to the server, for tests that are scripts.

use std::net::SocketAddr;

use serde_json::Value;

use crate::Report;

/// Prints the answer. An empty `password` in the body becomes the one of the setup.
pub async fn call(
    address: SocketAddr,
    code: &str,
    method: &str,
    path: &str,
    body: Option<&str>,
) -> u32 {
    let mut r = Report {
        failed: 0,
        expected: 0.0,
    };
    let (mut c, password) = crate::update::enter(address, code).await;
    let mut body: Option<Value> = body.map(|b| serde_json::from_str(b).expect("JSON"));
    if let Some(p) = body.as_mut().and_then(|b| b.get_mut("password")) {
        *p = password.into();
    }
    let (status, answer) = c.call(method, path, body).await;
    println!("{answer}");
    if !status.is_success() {
        r.failed += 1;
    }
    r.failed
}
