//! What a client gets that connects with TLS, as OpenSSL sees it.

mod common;

use std::fs;
use std::process::{Command, Stdio};

use common::Server;

/// Connects once and returns what OpenSSL says about it, or `None` if there was no connection.
fn openssl(server: &Server, options: &[&str]) -> Option<String> {
    let out = Command::new("openssl")
        .args(["s_client", "-connect", &server.address.to_string()])
        .args(options)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout) + String::from_utf8_lossy(&out.stderr);
    (out.status.success() && text.contains("-----BEGIN CERTIFICATE-----")).then(|| text.into())
}

#[tokio::test]
async fn the_certificate_and_the_signature_have_a_p384_key() {
    // A device with the certificate that an older version made.
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
    let old = rcgen::CertificateParams::new(vec!["gluur.local".into()]).unwrap();
    let old = old.self_signed(&key).unwrap().pem();
    let mut server = Server::start();
    let ours = server.dir.0.join("web/device-certificate.pem");
    assert!(!server.output.text().contains("made a new certificate"));
    server.kill();
    fs::remove_file(&ours).unwrap();
    fs::write(server.dir.0.join("web/tls.crt"), &old).unwrap();
    fs::write(server.dir.0.join("web/tls.key"), key.serialize_pem()).unwrap();
    for again in [false, true] {
        server.start_again(common::PROGRAM.as_ref(), &[]);
        let log = server.output.text();
        assert_eq!(
            log.contains("made a new certificate with a P-384 key"),
            !again,
            "{log}"
        );
        let said = openssl(&server, &[]).unwrap();
        for part in ["ecdsa_secp384r1_sha384", "384 bit", "TLSv1.3"] {
            assert!(said.contains(part), "{said}");
        }
        assert!(!said.contains(old.lines().nth(3).unwrap()));
        server.kill();
    }
    assert_eq!(
        fs::read_to_string(server.dir.0.join("web/tls.crt")).unwrap(),
        old
    );
}

/// `*` marks the groups for which OpenSSL sends a key at once. Without any, it is the first one.
#[tokio::test]
async fn a_client_gets_the_best_key_exchange_that_it_knows() {
    let server = Server::start();
    let group = |list: &str| {
        let said = openssl(&server, &["-groups", list, "-msg"])?;
        // The first of two only asks for a key of another group.
        let hellos = said.matches(", ServerHello").count();
        let found = said.lines().find_map(|l| {
            let name = l.strip_prefix("Negotiated TLS1.3 group: ");
            name.or_else(|| l.strip_prefix("Peer Temp Key: "))
        });
        let found = found.unwrap_or_else(|| panic!("{said}"));
        Some((found.to_owned(), hellos))
    };
    // What OpenSSL does by itself.
    let said = openssl(&server, &[]).unwrap();
    assert!(said.contains("X25519MLKEM768"), "{said}");
    for (list, best, hellos) in [
        ("X25519MLKEM768", "X25519MLKEM768", 1),
        ("*X25519MLKEM768:*X25519:P-256:P-384", "X25519MLKEM768", 1),
        // As older clients.
        ("X25519", "X25519", 1),
        ("*X25519:P-256:P-384", "X25519", 1),
        ("P-384", "secp384r1", 1),
        // It offers P-256 first, and has to try again.
        ("*P-256:P-384", "secp384r1", 2),
        ("*P-256:X25519MLKEM768", "X25519MLKEM768", 2),
    ] {
        let got = group(list).unwrap_or_else(|| panic!("{list}: no connection"));
        assert!(got.0.contains(best) && got.1 == hellos, "{list}: {got:?}");
    }
    // Never ML-KEM alone, and nothing that is not in our list.
    for list in [
        "MLKEM768",
        "SecP256r1MLKEM768",
        "P-256",
        "P-521",
        "ffdhe2048",
    ] {
        assert_eq!(group(list), None, "{list}");
    }
}
