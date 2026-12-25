//! The Gluur server. One program that starts itself again in several roles, each with only the rights it needs.

mod roles;
mod sandbox;
mod start;
mod test_video;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;

const HELP: &str = "\
Gluur: see and control a computer from a browser.

Usage: gluur run --board <name> --state <folder> [options]
       gluur test-video <seconds> --board <name> --state <folder> [options]

  --board   the hardware: nanokvm-pcie, nanokvm-cube, or `sim`, a simulated device that runs on any Linux PC
  --state   folder for the password, the certificate and the settings
  --listen  where to listen, for HTTPS (TCP) and WebRTC (UDP); normally 127.0.0.1:8443
  --fps     pictures per second, at most; normally 30
  --kbps    size of the video; normally 3000

`test-video` checks the video input and stores a sample in the folder. Nothing else may use the video hardware.
";

/// What the command line asks for.
#[derive(Debug, Clone)]
pub struct Options {
    pub board: String,
    pub state: PathBuf,
    pub listen: SocketAddr,
    pub fps: u32,
    pub kbps: u32,
}

fn options(args: &[String]) -> Result<Options, String> {
    let (mut board, mut state) = (None, None);
    let mut listen = SocketAddr::from(([127, 0, 0, 1], 8443));
    let (mut fps, mut kbps) = (30, 3000);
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
            "--fps" => fps = number(name, value, 1, 60)?,
            "--kbps" => kbps = number(name, value, 100, 50_000)?,
            _ => return Err(format!("unknown option {name}")),
        }
    }
    let board = board.ok_or("--board is missing")?;
    if board != "sim" && board_sg2002::board(&board).is_none() {
        return Err(format!("unknown board {board}"));
    }
    Ok(Options {
        board,
        state: state.ok_or("--state is missing")?,
        listen,
        fps,
        kbps,
    })
}

fn number(name: &str, value: &str, least: u32, most: u32) -> Result<u32, String> {
    let n = value.parse().ok().filter(|n| (least..=most).contains(n));
    n.ok_or_else(|| format!("{name} must be a number from {least} to {most}"))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("run") => options(&args[1..]).map(|o| start::run(&o)),
        // Used by `run` for the processes it starts.
        Some("role") if args.len() > 1 => options(&args[2..]).map(|o| roles::run(&args[1], &o)),
        Some("test-video") if args.len() > 1 => {
            let seconds = number("the time", &args[1], 1, 600);
            match seconds.and_then(|s| Ok(test_video::run(&options(&args[2..])?, s.into()))) {
                Ok(Ok(false)) => return ExitCode::FAILURE,
                r => r.map(|r| r.map(|_| ())),
            }
        }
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
            "--board sim --state x --fps 0",
            "--board sim --state x --kbps x",
            "--x y",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}
