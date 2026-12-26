//! The version comes from the Git tags: `v0.1.0-dev.2` is the version 0.1.0-dev.2, and three commits later it is 0.1.0-dev.2+3.g1a2b3c4.
//! `GLUUR_VERSION` is used first, and the version in `Cargo.toml` when there is no Git.

use std::path::Path;
use std::process::Command;

fn main() {
    println!("cargo::rerun-if-env-changed=GLUUR_VERSION");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let git = root.join(".git");
    // Our own repository, and not one that this folder happens to be in.
    let ask = |what: &[&str]| -> Option<String> {
        let mut c = Command::new("git");
        c.arg("--git-dir").arg(&git).arg("--work-tree").arg(&root);
        let out = c.args(what).output().ok()?;
        let text = String::from_utf8(out.stdout).ok()?;
        (out.status.success() && !text.trim().is_empty()).then(|| text.trim().to_owned())
    };
    // Cargo runs this again always if one of the files does not exist.
    for name in ["HEAD", "packed-refs", "refs/tags", "refs/heads"] {
        if git.join(name).exists() {
            println!("cargo::rerun-if-changed={}", git.join(name).display());
        }
    }
    let described = std::env::var("GLUUR_VERSION")
        .ok()
        .filter(|v| !v.is_empty())
        .or_else(|| ask(&["describe", "--tags", "--match", "v[0-9]*"]));
    let version = described.map_or(env!("CARGO_PKG_VERSION").to_owned(), |d| version(&d));
    println!("cargo::rustc-env=GLUUR_VERSION={version}");
}

/// From what `git describe` says. The commits after a tag come behind a `+`: with a `-` they would make 0.1.0 older than itself.
fn version(described: &str) -> String {
    let d = described.strip_prefix('v').unwrap_or(described);
    let (d, dirty) = match d.strip_suffix("-dirty") {
        Some(d) => (d, true),
        None => (d, false),
    };
    let mut parts = d.rsplitn(3, '-');
    let (hash, count, tag) = (parts.next(), parts.next(), parts.next());
    let mut out = match (tag, count, hash) {
        (Some(tag), Some(count), Some(hash))
            if hash.starts_with('g') && count.bytes().all(|b| b.is_ascii_digit()) =>
        {
            format!("{tag}+{count}.{hash}")
        }
        _ => d.to_owned(),
    };
    if dirty {
        out.push(if out.contains('+') { '.' } else { '+' });
        out.push_str("dirty");
    }
    out
}
