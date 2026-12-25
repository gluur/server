//! The Gluur server. One program that starts itself again in several roles, each with only the rights it needs.

mod roles;
mod sandbox;
mod start;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;

const HELP: &str = "\
Gluur: see and control a computer from a browser.

Usage: gluur run --board sim --state <folder> [--listen <address:port>]

  --board   the hardware; `sim` is a simulated device that runs on any Linux PC
  --state   folder for the password, the certificate and the settings
  --listen  where to listen, for HTTPS (TCP) and WebRTC (UDP); normally 127.0.0.1:8443
";

/// What the command line asks for.
#[derive(Debug, Clone)]
pub struct Options {
    pub board: String,
    pub state: PathBuf,
    pub listen: SocketAddr,
}

fn options(args: &[String]) -> Result<Options, String> {
    let (mut board, mut state) = (None, None);
    let mut listen = SocketAddr::from(([127, 0, 0, 1], 8443));
    let mut args = args.iter();
    while let Some(name) = args.next() {
        let value = args.next().ok_or_else(|| format!("{name} needs a value"))?;
        match name.as_str() {
            "--board" => board = Some(value.clone()),
            "--state" => state = Some(PathBuf::from(value)),
            "--listen" => {
                listen = value
                    .parse()
                    .map_err(|_| format!("{value} is not an address with a port"))?
            }
            _ => return Err(format!("unknown option {name}")),
        }
    }
    let board = board.ok_or("--board is missing")?;
    if board != "sim" {
        return Err(format!("unknown board {board}; known: sim"));
    }
    Ok(Options {
        board,
        state: state.ok_or("--state is missing")?,
        listen,
    })
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("run") => options(&args[1..]).map(|o| start::run(&o)),
        // Used by `run` for the processes it starts.
        Some("role") if args.len() > 1 => options(&args[2..]).map(|o| roles::run(&args[1], &o)),
        Some("--version") => {
            println!("gluur {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Some("--help" | "-h") => {
            print!("{HELP}");
            return ExitCode::SUCCESS;
        }
        _ => Err(format!("what should I do?\n\n{HELP}")),
    };
    match result {
        Ok(Ok(())) => ExitCode::SUCCESS,
        Ok(Err(e)) => {
            eprintln!(
                "gluur {}: {e}",
                args.get(1)
                    .filter(|_| args[0] == "role")
                    .map_or("", String::as_str)
            );
            ExitCode::FAILURE
        }
        Err(e) => {
            eprintln!("gluur: {e}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_are_checked() {
        let parse = |s: &str| options(&s.split_whitespace().map(String::from).collect::<Vec<_>>());
        let o = parse("--board sim --state /tmp/x --listen [::1]:1").unwrap();
        assert_eq!(o.listen, "[::1]:1".parse().unwrap());
        for bad in [
            "",
            "--board sim",
            "--board x --state y",
            "--board sim --state",
            "--board sim --state x --listen 1",
            "--x y",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}
