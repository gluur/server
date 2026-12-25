//! Makes keys and signed updates. It never runs on a device.

use std::fs::OpenOptions;
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::process::ExitCode;

use gluur_update::package::{PROGRAM, pack};
use ring::signature::{Ed25519KeyPair, KeyPair};

const HELP: &str = "\
Usage: gluur-sign test-key <new file>
       gluur-sign public <key file>
       gluur-sign pack <key file> <version> <board>[,<board>...] <new file> <gluur program> [more files]

`test-key` makes a key for tests. The key for real releases is the owner's: nobody has made it yet,.
`public` shows the public part, for `gluur run --update-key`. `pack` makes an update.
";

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

fn key(file: &str) -> io::Result<Ed25519KeyPair> {
    let mut seed = Vec::new();
    std::fs::File::open(file)?.take(33).read_to_end(&mut seed)?;
    Ed25519KeyPair::from_seed_unchecked(&seed)
        .map_err(|_| io::Error::other(format!("{file} is no key")))
}

/// Never replaces a file: it could be a key.
fn new_file(path: &str, mode: u32, data: &[u8]) -> io::Result<()> {
    let mut o = OpenOptions::new();
    let mut f = o.write(true).create_new(true).mode(mode).open(path)?;
    f.write_all(data)?;
    f.sync_all()
}

fn test_key(file: &str) -> io::Result<()> {
    let mut seed = [0; 32];
    rustix::rand::getrandom(&mut seed, rustix::rand::GetRandomFlags::empty())?;
    new_file(file, 0o600, &seed)
}

fn make(args: &[String]) -> io::Result<()> {
    let [key_file, version, boards, out, program, more @ ..] = args else {
        return Err(io::Error::other(HELP));
    };
    let version = version.parse();
    let version = version.map_err(|()| io::Error::other("a version is three numbers: 1.2.3"))?;
    let boards: Vec<String> = boards.split(',').map(str::to_owned).collect();
    let mut files = vec![(PROGRAM.to_owned(), std::fs::read(program)?)];
    for f in more {
        let name = Path::new(f).file_name().unwrap_or_default();
        files.push((name.to_string_lossy().into_owned(), std::fs::read(f)?));
    }
    let data = pack(version, &boards, &files, &key(key_file)?)?;
    new_file(out, 0o644, &data)?;
    println!(
        "{out}: version {version} for {}, {} bytes",
        boards.join(", "),
        data.len()
    );
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["test-key", file] => test_key(file),
        ["public", file] => key(file).map(|k| println!("{}", hex(k.public_key().as_ref()))),
        ["pack", ..] => make(&args[1..]),
        _ => {
            eprint!("{HELP}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("gluur-sign: {e}");
            ExitCode::FAILURE
        }
    }
}
