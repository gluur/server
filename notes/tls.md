# HTTPS: certificate and key exchange

## The certificate that the device makes

It has a P-384 key and is signed with SHA-384, and TLS signs with the same key. It is made once and is valid from 2025 to 2049, because the device may not know the time yet.
It is in `device-certificate.pem` in the folder of the web role, together with its key, so that a power cut cannot leave two that do not fit.

### Devices that have an older one

Versions up to 0.1.0-rc.3 made a certificate with a P-256 key, in `tls.crt` and `tls.key`. At its first start a newer version makes a new one, once:

| What | What happens |
|---|---|
| The old certificate | stays where it is, and is not used. An older version finds it again when somebody goes back |
| The new one cannot be stored | the old one stays in use, and the next start tries again |
| A certificate from the owner | is used as before, whatever its key is. It is never replaced |
| The owner deletes the own certificate later | then the device uses the new kind, not the old one |

What people notice:

- **Browsers** warn once more, because they stored an exception for the old certificate. Who put the old one into the list of trusted certificates has to do it again with the new one.
- **Passkeys** are not lost: they belong to the name in the address bar, not to the certificate. But browsers refuse them until they trust the certificate again.
- **Programs** that have a copy of the certificate in a file, such as MCP clients with `NODE_EXTRA_CA_CERTS`, do not connect until they have the new one.
- **The page that started the update** belongs to the old version. It cannot see that the device is back, because the browser refuses the new certificate in the background. After a few minutes it says that the
  device does not answer yet. Loading the page again helps.

The log has the fingerprint of both when it happens, and the page says under **Settings**, **Device**, **Certificate** that there is a new one.

## WebRTC

The certificate of DTLS is made for each viewer, and its fingerprint goes through the page. It has a P-384 key too.

| Browser | P-384 from the other side | How we know |
|---|---|---|
| Chromium | yes | tested, with DTLS 1.2 or 1.3 as the browser chooses |
| Firefox | yes | from its source: WebRTC does not change the list of signatures of NSS, which has `ecdsa_secp384r1_sha384`. Not tested |
| Safari | yes | from the source of BoringSSL, which it uses for WebRTC: `ECDSA_SECP384R1_SHA384` is in the list. Not tested |

Browsers make P-256 certificates for themselves, and we have to accept those.

## Where P-256 is still used

| Where | Can it go? |
|---|---|
| Passkeys (ES256) | No. Most authenticators have nothing else |
| The certificate of the browser in WebRTC | No. Browsers make it |
| Key exchange of WebRTC, after X25519 | Yes, with one setting: X25519 and P-384 stay. RFC 8827 asks every implementation for P-256, so it is still there for programs that have nothing else |
| A certificate from the owner | No. It is theirs |
| SSH keys that people add | It could be refused, but somebody could lose the way in |
| Reading the list of updates | No. The site chooses its certificate. What we install is signed with P-384 |
| Wi-Fi with WPA3 | No. The standard needs it, and it is a program of the system |

Sessions, tokens for programs and recovery codes are random numbers with a hash, without any curve.
