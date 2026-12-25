//! Memory of a process with `tokio` and `rustls` that only waits.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use rustls::pki_types::ServerName;
use rustls::{ClientConnection, StreamOwned};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::{Result, tls};

const CONNECTIONS: usize = 8;

/// Prints its port, then serves until it is stopped.
pub fn child() -> Result<()> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let (server, _) = tls::configs(tls::ring())?;
            let acceptor = tokio_rustls::TlsAcceptor::from(server);
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
            println!("{}", listener.local_addr()?.port());
            loop {
                let (sock, _) = listener.accept().await?;
                let acceptor = acceptor.clone();
                tokio::spawn(async move {
                    if let Ok(mut s) = acceptor.accept(sock).await {
                        let mut b = [0; 64];
                        while let Ok(n) = s.read(&mut b).await {
                            if n == 0 || s.write_all(&b[..n]).await.is_err() {
                                break;
                            }
                        }
                    }
                });
            }
        })
}

fn memory(pid: u32) -> Result<String> {
    let s = std::fs::read_to_string(format!("/proc/{pid}/status"))?;
    let get = |k: &str| {
        s.lines()
            .find_map(|l| l.strip_prefix(k))
            .and_then(|v| v.split_whitespace().next())
            .and_then(|v| v.parse::<f64>().ok())
            .map_or("?".into(), |v| format!("{:.2}", v / 1024.0))
    };
    Ok(format!(
        "{} MB resident, of which {} MB its own data (the rest is program code)",
        get("VmRSS:"),
        get("RssAnon:")
    ))
}

pub fn run() -> Result<()> {
    let mut child = Command::new(std::env::current_exe()?)
        .arg("--idle-child")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()?;
    let result = measure(&mut child);
    child.kill()?;
    child.wait()?;
    result
}

fn measure(child: &mut std::process::Child) -> Result<()> {
    let mut line = String::new();
    BufReader::new(child.stdout.take().ok_or("no output")?).read_line(&mut line)?;
    let port: u16 = line.trim().parse()?;
    std::thread::sleep(Duration::from_millis(300));
    println!("idle tokio+rustls: {}", memory(child.id())?);

    let config = Arc::new(tls::any_certificate(tls::ring())?);
    let mut open = Vec::new();
    for _ in 0..CONNECTIONS {
        let conn = ClientConnection::new(config.clone(), ServerName::try_from("localhost")?)?;
        let mut s = StreamOwned::new(conn, TcpStream::connect(("127.0.0.1", port))?);
        s.write_all(b"hello")?;
        s.read_exact(&mut [0; 5])?;
        open.push(s);
    }
    println!(
        "idle with {CONNECTIONS} open TLS connections: {}",
        memory(child.id())?
    );
    Ok(())
}
