//! The way of a release, as `notes/signing-keys.md` tells it: the keys are made and used by openssl alone. These are only for this test.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Folder {
    fn run(&self, program: &str, args: &str) -> Output {
        let args = args.split_whitespace();
        let mut command = Command::new(program);
        let out = command.args(args).current_dir(&self.0).output();
        out.unwrap_or_else(|e| panic!("{program}: {e}"))
    }

    fn openssl(&self, args: &str) {
        let out = self.run("openssl", args);
        assert!(out.status.success(), "{args}: {out:?}");
    }

    /// What it wrote, and whether it worked.
    fn sign(&self, args: &str) -> (bool, String) {
        let out = self.run(env!("CARGO_BIN_EXE_gluur-sign"), args);
        let text = [out.stdout, out.stderr].concat();
        (out.status.success(), String::from_utf8(text).unwrap())
    }

    fn there(&self, name: &str) -> bool {
        Path::new(&self.0).join(name).exists()
    }
}

#[test]
fn a_release_is_signed_by_openssl() {
    let f = Folder(std::env::temp_dir().join(format!("gluur-sign-{}", std::process::id())));
    std::fs::create_dir(&f.0).unwrap();
    std::fs::write(f.0.join("program"), "the program").unwrap();
    std::fs::write(f.0.join("other"), "another program").unwrap();
    for k in ["daily", "offline"] {
        f.openssl(&format!(
            "genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-384 -aes-256-cbc -pass pass:for-this-test -out {k}.pem"
        ));
        f.openssl(&format!(
            "pkey -in {k}.pem -passin pass:for-this-test -pubout -out {k}.pub.pem"
        ));
    }
    f.openssl("pkey -pubin -in daily.pub.pem -outform DER -out daily.pub.der");
    let (ok, digits) = f.sign("public daily.pub.pem");
    assert!(ok && digits.starts_with("04"), "{digits}");
    assert_eq!(f.sign("public daily.pub.der"), (true, digits.clone()));
    let digits = digits.lines().next().unwrap().to_owned();

    let (ok, text) =
        f.sign("prepare --retire offline.pub.pem 1.2.3 nanokvm-cube,sim u.tosign program");
    assert!(ok && text.contains("nanokvm-cube"), "{text}");
    f.openssl("dgst -sha384 -sign daily.pem -passin pass:for-this-test -out u.sig u.tosign");
    // The wrong key or another program: nothing is written.
    for bad in [
        "finish u.tosign u.sig offline.pub.pem u.update program",
        "finish u.tosign u.sig daily.pub.pem u.update other",
        "finish u.tosign program daily.pub.pem u.update program",
        "finish program u.sig daily.pub.pem u.update program",
        "finish u.tosign u.sig daily.pem u.update program",
    ] {
        assert!(!f.sign(bad).0, "{bad}");
        assert!(!f.there("u.update"), "{bad}");
    }
    let (ok, text) = f.sign("finish u.tosign u.sig daily.pub.pem u.update program");
    assert!(
        ok && text.contains("version 1.2.3 for nanokvm-cube, sim"),
        "{text}"
    );
    assert!(text.contains("ends the key"), "{text}");
    assert!(text.contains("not built into"), "{text}");
    assert!(f.sign(&format!("check u.update {digits}")).0);
    assert!(!f.sign("check u.update offline.pub.pem").0);
    // Nothing is replaced.
    assert!(
        !f.sign("finish u.tosign u.sig daily.pub.pem u.update program")
            .0
    );
    assert!(!f.sign("test-key daily.pem").0);

    // A whole system. The way of the signature is the same.
    let (ok, text) =
        f.sign("prepare --system 2.0.0 1.2.3 nanokvm-cube s.tosign program other");
    assert!(ok, "{text}");
    f.openssl("dgst -sha384 -sign daily.pem -passin pass:for-this-test -out s.sig s.tosign");
    for bad in [
        "prepare --system 2.0.0 1.2.3 nanokvm-cube x.tosign program",
        "prepare --system 2.0.0 1.2.3 nanokvm-cube x.tosign program other program",
        "prepare --system 2.0 1.2.3 nanokvm-cube x.tosign program other",
        "finish s.tosign s.sig daily.pub.pem s.update other program",
        "finish s.tosign s.sig daily.pub.pem s.update program",
        "finish u.tosign s.sig daily.pub.pem s.update program",
    ] {
        assert!(!f.sign(bad).0, "{bad}");
        assert!(!f.there("s.update") && !f.there("x.tosign"), "{bad}");
    }
    let (ok, text) = f.sign("finish s.tosign s.sig daily.pub.pem s.update program other");
    assert!(
        ok && text.contains("system 2.0.0 with version 1.2.3 for nanokvm-cube"),
        "{text}"
    );

    // Other keys are refused, not misread.
    f.openssl("genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -out small.pem");
    f.openssl("pkey -in small.pem -pubout -out small.pub.pem");
    assert!(!f.sign("public small.pub.pem").0);
}
