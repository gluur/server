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
