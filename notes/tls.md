# HTTPS: certificate and key exchange

## The certificate that the device makes

It has a P-384 key and is signed with SHA-384, and TLS signs with the same key. It is valid from 2025 to 2049, because the device may not know the time yet. There is a new one only when the device gets another name, see [hostname.md](hostname.md).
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

## The key exchange

| Client | Key exchange |
|---|---|
| Knows X25519MLKEM768 (Chromium, OpenSSL 3.5) | X25519MLKEM768 |
| Knows X25519, not the first | X25519 |
| Knows neither of them | P-384 |
| Has only P-256 | no connection |

Somebody can store traffic today and decrypt it when there is a quantum computer. ML-KEM is made against that, but it is young. So it is used only together with X25519 (RFC 10024): both must be broken.
ML-KEM alone is not offered. This protects only what is sent. The certificate and its signature are still of the older kind, which is enough as long as nobody has such a computer at the moment of the connection.

### Our own choice for each client

`rustls` 0.23 does not use the order that a server gives. It has its own, with P-384 before X25519. Browsers offer both and send a key for X25519 at once. So a browser without X25519MLKEM768, or with a server
that does not have it, needed one more round trip and the slow P-384, also when it came back. Up to 0.1.0-rc.3 this was so for every browser that offers P-384. Now the server reads first what the client
knows, and has one configuration for the first two rows and one for P-384 (`Tls` in `cert.rs`). Both share the stored sessions.

### Which library

Compared in December 2026, in a small program with nothing but TLS, for `riscv64gc-unknown-linux-musl` in QEMU, with a P-384 certificate. Only the relations count: the device is slower.

| | `ring` alone | `ring` and `ml-kem` 0.3.8 | `aws-lc-rs` |
|---|---|---|---|
| Size of the program | 1135 kB | 1178 kB | 1845 kB |
| Most memory, with QEMU itself | 14.2 MB | 16.3 MB | 16.9 MB |
| New connection, X25519 | 3.5 ms | 3.5 ms | 1.8 ms |
| New connection, X25519MLKEM768 | - | 3.7 ms | 2.0 ms |
| Known client, X25519MLKEM768 | - | 0.6 ms | 1.3 ms |
| More C code | - | none | a whole library |
| riscv64 with musl | works | works | works with Debian's musl headers, but is not in its list of platforms |
| Licence | Apache-2.0 and ISC | Apache-2.0 or MIT | Apache-2.0 or ISC, and others inside |

**Chosen: `ml-kem`.** It is small, has no C, and leaves everything else as it was. `aws-lc-rs` signs faster with P-384, which matters once for each browser, and is slower in all other connections.

What speaks against `ml-kem`: its own README says that it "has never been independently audited". A mistake in it cannot make a connection weaker than X25519 alone, as long as it does not harm the memory
of the program, and it has no `unsafe` parts of ours around it. It gets 1184 bytes from strangers before the login.

### Tested

- The vectors of NIST for ML-KEM-768: 25 exchanges, and 10 keys of which 5 must be refused. They are in `crates/gluur-web/src/ml-kem-768.txt`. The 265 of the Wycheproof project passed too, on the PC and as riscv64, outside this repository.
- Shares that are too short, too long, in the wrong order, with numbers that are too high, or with an X25519 key of zeros are refused.
- OpenSSL 3.5 and Chromium 156 use X25519MLKEM768. OpenSSL with only older groups connects as in the table above.

## Many connections at once

`crates/gluur-web/src/crowd.rs`. Without a login somebody could open connections, say nothing, and so keep everybody else out. A review found that on 2026-12-28, and a test showed it: with
64 such connections nobody else got in. Now nobody waits for a place. When there is none, another connection goes.

| Limit | Value |
|---|---|
| Connections without a login | 40, and 8 for one address (IPv6: one /64) |
| Kept for connections with a login or a token | 24, and 8 for one user. More count as without a login when there is no room |
| How long a connection can stay without a login | 2 minutes, then what is being answered has 10 seconds |
| The whole body of a request, except uploads | 10 seconds, then `408` |
| An upload from which nothing comes | 20 seconds, as before |

- Plain HTTP (port 80) has 16 places, and 8 for one address. One more is closed at once.
- From an address with too many goes one that only waits for its next request, otherwise the oldest.
- When all 40 are taken, one goes from the address that has the most. Addresses from which somebody was logged in during the last 24 hours go last.
- Each request says again whether there is a login. An open page (WebSocket) does not count here, see "Places for pages" in `users.md`.
- There is only HTTP/1.1, so one connection has one request at a time.

What stays: somebody with more than 40 addresses in the same network, who never stops, can keep out a person whose address the device does not know yet. Behind a proxy all people have the same
address and share the 8 places until they are logged in. That is enough for a few browsers, each with a stream: a logged-in connection has a place of its own, and an open page does not
count. A larger number would let fewer addresses fill all places.

## What a connection costs

The work of the server for one connection, `gluur-bench tls`, for riscv64 in QEMU. `new` signs, `known` continues a stored session of the same client. Not measured on a device yet.

| Certificate | Key exchange | New | Known |
|---|---|---|---|
| P-256 | X25519 | 0.7 ms | 0.4 ms |
| P-384 | X25519 | 3.5 ms | 0.4 ms |
| P-384 | X25519MLKEM768 | 3.7 ms | 0.6 ms |
| P-256 | P-384 | 6.2 ms | 5.9 ms |
| P-384 | P-384 | 8.8 ms | 5.9 ms |

The P-384 key costs about 3 ms more for a new client and nothing for a known one. The server stores 256 sessions, until it restarts. Making the certificate takes 9 ms, once.

## WebRTC


There is no post-quantum key exchange here yet. By what others wrote until December 2026, Firefox offers it with DTLS 1.3, Chrome has it since version 149 and Safari not. Our DTLS library has it in its repository, but in no release.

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
