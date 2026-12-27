//! Makes signed updates. It never runs on a device, and it never sees the private keys of releases: those sign somewhere else, with openssl or
//! in a hardware token. See `notes/signing-keys.md`.

use std::fs::OpenOptions;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::process::ExitCode;

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use gluur_update::Version;
use gluur_update::package::{
    KEYS, PROGRAM, PublicKey, SYSTEM, Signature, check, fingerprint, finish, public_key, to_sign,
};
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P384_SHA384_FIXED_SIGNING, EcdsaKeyPair, KeyPair};

const HELP: &str = "\
Usage: gluur-sign prepare [--retire <public key>] <version> <board>[,<board>...] <new file to sign> <gluur program> [more files]
       gluur-sign prepare [--retire <public key>] --system <version> <version of its server> <board>[,<board>...] <new file to sign> <kernel> <system>
       gluur-sign finish <file to sign> <signature> <public key> <new update> <the same files>
       gluur-sign check <update> [<public key>...]
       gluur-sign public <public key>
       gluur-sign test-key <new file>
       gluur-sign test-pack <test key> [--system <version>] <version> <board>[,<board>...] <new update> <the files>

`prepare` writes what must be signed, with ECDSA, P-384 and SHA-384. Sign that file elsewhere, for example:
    openssl dgst -sha384 -sign daily.pem -out update.sig update.tosign
`finish` puts the signature and the same files together, and checks the result. `check` without a key uses the keys that are built in.
An update has a server, or with `--system` a whole system: the file for the boot loader and the image of the rest, with the server in it.
`--retire` ends the other key on each device that installs the update. `public` shows a key as text for the source of the server.
A public key is a file from `openssl pkey -pubout`, or its 194 digits. This program reads no private keys, except those that `test-key` makes.
";

/// What stands before the point in a public key of this kind. RFC 5480: id-ecPublicKey with secp384r1, and a string of 97 bytes.
const HEAD: [u8; 23] = [
    0x30, 0x76, 0x30, 0x10, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x05, 0x2b,
    0x81, 0x04, 0x00, 0x22, 0x03, 0x62, 0x00,
];

type Files = Vec<(String, Vec<u8>)>;

fn wrong(text: impl Into<String>) -> io::Error {
    io::Error::other(text.into())
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

fn read(file: &str) -> io::Result<Vec<u8>> {
    std::fs::read(file).map_err(|e| wrong(format!("{file}: {e}")))
}

/// Never replaces a file: it could be a key.
fn new_file(path: &str, mode: u32, data: &[u8]) -> io::Result<()> {
    let mut o = OpenOptions::new();
    let f = o.write(true).create_new(true).mode(mode).open(path);
    let mut f = f.map_err(|e| wrong(format!("{path}: {e}")))?;
    f.write_all(data)?;
    f.sync_all()
}

/// A file, PEM or DER, or the digits themselves.
fn public(from: &str) -> io::Result<PublicKey> {
    if let Some(k) = public_key(from) {
        return Ok(k);
    }
    let data = read(from)?;
    let text = String::from_utf8_lossy(&data);
    let pem = text
        .split_once("-----BEGIN PUBLIC KEY-----")
        .and_then(|(_, t)| t.split_once("-----END PUBLIC KEY-----"))
        .and_then(|(t, _)| {
            let t: String = t.split_whitespace().collect();
            BASE64_STANDARD.decode(t).ok()
        });
    let key = pem.as_deref().unwrap_or(&data).strip_prefix(&HEAD);
    let key = key.and_then(|k| PublicKey::try_from(k).ok());
    key.filter(|k| k[0] == 4)
        .ok_or_else(|| wrong(format!("{from} is no public key for P-384")))
}

/// openssl and tokens give two numbers in DER (RFC 3279, 2.2.3), some programs for tokens the 96 bytes.
fn signature(data: &[u8]) -> Option<Signature> {
    if let Ok(s) = Signature::try_from(data) {
        return Some(s);
    }
    let (&[0x30, n], mut rest) = data.split_first_chunk()? else {
        return None;
    };
    if usize::from(n) != rest.len() {
        return None;
    }
    let mut out = [0; 96];
    for half in out.as_chunks_mut::<48>().0 {
        let (&[0x02, n], after) = rest.split_first_chunk()? else {
            return None;
        };
        let (number, after) = after.split_at_checked(n.into())?;
        rest = after;
        // It has a zero in front when it would look negative otherwise, and is short when it is small.
        let zeros = number.iter().take_while(|b| **b == 0).count();
        let number = &number[zeros..];
        half[48usize.checked_sub(number.len())?..].copy_from_slice(number);
    }
    rest.is_empty().then_some(out)
}

fn version(text: &str) -> io::Result<Version> {
    let v = text.parse();
    v.map_err(|()| wrong("a version looks like 1.2.3 or 1.2.3-dev.4"))
}

/// Takes `--system <version>` from the front.
fn system(args: &[String]) -> io::Result<(Option<Version>, &[String])> {
    match args {
        [option, v, rest @ ..] if option == "--system" => Ok((Some(version(v)?), rest)),
        _ => Ok((None, args)),
    }
}

/// The files get their names in the update here.
fn files(system: bool, all: &[String]) -> io::Result<Files> {
    if system {
        let [kernel, image] = all else {
            return Err(wrong("a system is two files, the kernel and the rest"));
        };
        let [k, i] = SYSTEM.map(str::to_owned);
        return Ok(vec![(k, read(kernel)?), (i, read(image)?)]);
    }
    let [program, more @ ..] = all else {
        return Err(wrong(HELP));
    };
    let mut files = vec![(PROGRAM.to_owned(), read(program)?)];
    for f in more {
        let name = Path::new(f).file_name().unwrap_or_default();
        files.push((name.to_string_lossy().into_owned(), read(f)?));
    }
    Ok(files)
}

/// What must be signed, and the files.
fn list(
    server: &str,
    system: Option<Version>,
    boards: &str,
    files: &Files,
    retires: &[PublicKey],
) -> io::Result<Vec<u8>> {
    let boards: Vec<String> = boards.split(',').map(str::to_owned).collect();
    to_sign(version(server)?, system, &boards, files, retires)
}

/// Says what an update is, if one of the keys signed it.
fn show(name: &str, update: &[u8], keys: &[PublicKey]) -> io::Result<()> {
    let list =
        check(update, keys).map_err(|p| wrong(format!("{name}: no device takes this: {p:?}")))?;
    let system = list.system.map(|s| format!("system {s} with "));
    println!(
        "{name}: {}version {} for {}, {} bytes",
        system.unwrap_or_default(),
        list.version,
        list.boards.join(", "),
        update.len()
    );
    for f in &list.files {
        println!("  {} {}", f.sha256, f.name);
    }
    for k in &list.retires {
        println!("  ends the key {k}");
    }
    Ok(())
}

fn prepare(args: &[String]) -> io::Result<()> {
    let (retires, args) = match args {
        [option, key, rest @ ..] if option == "--retire" => (vec![public(key)?], rest),
        _ => (Vec::new(), args),
    };
    let (system, args) = system(args)?;
    let [version, boards, out, all @ ..] = args else {
        return Err(wrong(HELP));
    };
    let files = files(system.is_some(), all)?;
    let signed = list(version, system, boards, &files, &retires)?;
    new_file(out, 0o644, &signed)?;
    println!("{out} must be signed. This is in it:");
    println!("{}", String::from_utf8_lossy(&signed));
    Ok(())
}

/// Whether the file to sign is for a system. If somebody changed it, the check at the end says so.
fn is_system(signed: &[u8]) -> bool {
    let text = String::from_utf8_lossy(signed);
    text.lines().any(|l| l.starts_with("system = "))
}

fn finish_it(args: &[String]) -> io::Result<()> {
    let [signed, sig, key, out, all @ ..] = args else {
        return Err(wrong(HELP));
    };
    let sig = signature(&read(sig)?)
        .ok_or_else(|| wrong(format!("{sig} is no signature with ECDSA and P-384")))?;
    let signed = read(signed)?;
    let files = files(is_system(&signed), all)?;
    let update = finish(&signed, &sig, &files)?;
    // Before it is written, so that a wrong one never lies around.
    show(out, &update, &[public(key)?])?;
    new_file(out, 0o644, &update)?;
    if check(&update, KEYS).is_err() {
        println!("Note: this key is not built into this version of Gluur.");
    }
    Ok(())
}

fn check_it(args: &[String]) -> io::Result<()> {
    let [update, keys @ ..] = args else {
        return Err(wrong(HELP));
    };
    let keys = keys.iter().map(|k| public(k));
    let keys = keys.collect::<io::Result<Vec<_>>>()?;
    let keys = if keys.is_empty() { KEYS } else { &keys };
    if keys.is_empty() {
        return Err(wrong("no keys are built in yet"));
    }
    show(update, &read(update)?, keys)
}

fn test_key(file: &str) -> io::Result<()> {
    let (kind, random) = (&ECDSA_P384_SHA384_FIXED_SIGNING, SystemRandom::new());
    let bad = |_| wrong("cannot make a key");
    let key = EcdsaKeyPair::generate_pkcs8(kind, &random).map_err(bad)?;
    new_file(file, 0o600, key.as_ref())?;
    let pair = test_pair(file)?;
    let public = [&HEAD, pair.public_key().as_ref()].concat();
    new_file(&format!("{file}.pub"), 0o644, &public)
}

fn test_pair(file: &str) -> io::Result<EcdsaKeyPair> {
    let (kind, random) = (&ECDSA_P384_SHA384_FIXED_SIGNING, SystemRandom::new());
    let pair = EcdsaKeyPair::from_pkcs8(kind, &read(file)?, &random);
    pair.map_err(|_| wrong(format!("{file} is no key from `test-key`")))
}

fn test_pack(args: &[String]) -> io::Result<()> {
    let [key, args @ ..] = args else {
        return Err(wrong(HELP));
    };
    let (system, args) = system(args)?;
    let [version, boards, out, all @ ..] = args else {
        return Err(wrong(HELP));
    };
    let pair = test_pair(key)?;
    let files = files(system.is_some(), all)?;
    let signed = list(version, system, boards, &files, &[])?;
    let sig = pair.sign(&SystemRandom::new(), &signed);
    let sig = sig.map_err(|_| wrong("cannot sign"))?;
    let sig = sig.as_ref().try_into().map_err(io::Error::other)?;
    let update = finish(&signed, &sig, &files)?;
    new_file(out, 0o644, &update)?;
    println!("{out}: version {version} for {boards}, only for tests");
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["prepare", ..] => prepare(&args[1..]),
        ["finish", ..] => finish_it(&args[1..]),
        ["check", ..] => check_it(&args[1..]),
        ["public", key] => public(key).map(|k| {
            println!("{}", hex(&k));
            eprintln!("fingerprint {}", fingerprint(&k));
        }),
        ["test-key", file] => test_key(file),
        ["test-pack", ..] => test_pack(&args[1..]),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn der(r: &[u8], s: &[u8]) -> Vec<u8> {
        let part = |n: &[u8]| [&[0x02, n.len() as u8], n].concat();
        let both = [part(r), part(s)].concat();
        [&[0x30, both.len() as u8], &both[..]].concat()
    }

    /// The owner has these two fingerprints on paper.
    #[test]
    fn the_built_in_keys_are_those_of_the_owner() {
        let keys = ["daily", "offline"].map(|name| {
            let folder = concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../crates/gluur-update/keys"
            );
            public(&format!("{folder}/{name}.pub.pem")).unwrap()
        });
        assert_eq!(KEYS, keys);
        let papers = KEYS.iter().map(fingerprint).collect::<Vec<_>>();
        assert_eq!(
            papers,
            [
                "409b080307b9b31b27c67c92144748430e95005fcd01a0bf087eb554a23d6a18",
                "f11405c629c9800f73e6d71793711c9dd64f84f9f7e5596a47fea6663bd4e37e",
            ]
        );
    }

    #[test]
    fn signatures_are_read_in_both_forms() {
        let mut raw = [7; 96];
        raw[0] = 0x80;
        raw[48] = 0;
        assert_eq!(signature(&raw), Some(raw));
        let r = [&[0], &raw[..48]].concat();
        let good = der(&r, &raw[49..]);
        assert_eq!(signature(&good), Some(raw));
        // 96 bytes are always taken for the short form. `finish` checks the signature afterwards.
        for n in (0..good.len()).filter(|n| *n != 96) {
            assert_eq!(signature(&good[..n]), None, "{n}");
        }
        assert_eq!(signature(&[&good[..], &[0]].concat()), None);
        // Numbers that are too large, too many, or something else.
        assert_eq!(signature(&der(&[1; 49], &[1; 48])), None);
        assert_eq!(signature(&der(&[1; 48], &[1; 60])), None);
        let mut other = good.clone();
        other[2] = 3;
        assert_eq!(signature(&other), None);
        assert_eq!(signature(b""), None);
    }
}
