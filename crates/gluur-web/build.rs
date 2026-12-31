//! Makes what the page is served from: one script of all modules in `page`, and gzip forms of the files that are worth it.

use std::env;
use std::path::PathBuf;
use std::process::{Command, exit};

/// Another version may make another script.
const ESBUILD: &str = "0.25.5";

fn main() {
    println!("cargo::rerun-if-changed=../../page");
    println!("cargo::rerun-if-env-changed=GLUUR_ESBUILD");
    let folder = |name: &str| PathBuf::from(env::var_os(name).expect("cargo sets it"));
    let page = folder("CARGO_MANIFEST_DIR").join("../../page");
    let out = folder("OUT_DIR");

    let esbuild = env::var_os("GLUUR_ESBUILD").unwrap_or_else(|| "esbuild".into());
    let version = Command::new(&esbuild).arg("--version").output();
    let version = version.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned());
    if version.as_deref().ok() != Some(ESBUILD) {
        let found = match version {
            Ok(v) => format!("it is version {v:?}"),
            Err(e) => e.to_string(),
        };
        stop(&format!(
            "The web page needs esbuild {ESBUILD}, and {} cannot be used: {found}.\n\
             Put that version in PATH, or give its path in GLUUR_ESBUILD. Debian 13 has it in the package `esbuild`.\n\
             On the build machine tools/setup-build-machine.sh gets it, and tools/env.sh names it.",
            esbuild.display()
        ));
    }

    let mut bundle = Command::new(&esbuild);
    bundle.current_dir(&page).args([
        "app.js",
        "--bundle",
        "--minify",
        "--format=esm",
        "--charset=utf8",
        // What the page is written for, see `page/jsconfig.json`. Nothing has to be written in an older way.
        "--target=es2022",
        // Not from any file that happens to be there.
        "--tsconfig-raw={}",
        "--log-level=warning",
    ]);
    let script = out.join("app.js");
    std::fs::write(&script, run(&mut bundle)).expect("the folder of cargo");

    for file in [page.join("index.html"), page.join("style.css"), script] {
        let mut packed = file.file_name().expect("a file").to_owned();
        packed.push(".gz");
        // Without name and time, so that the same file always gives the same bytes.
        let mut gzip = Command::new("gzip");
        gzip.args(["-n", "-9", "-c"]).arg(&file);
        std::fs::write(out.join(packed), run(&mut gzip)).expect("the folder of cargo");
    }
}

/// What the program writes. A warning stops the build too.
fn run(command: &mut Command) -> Vec<u8> {
    let name = command.get_program().display().to_string();
    let done = command
        .output()
        .unwrap_or_else(|e| stop(&format!("{name}: {e}")));
    if !done.status.success() || !done.stderr.is_empty() {
        stop(&format!(
            "{name} failed, {}:\n{}",
            done.status,
            String::from_utf8_lossy(&done.stderr)
        ));
    }
    done.stdout
}

fn stop(why: &str) -> ! {
    eprintln!("{why}");
    exit(1)
}
