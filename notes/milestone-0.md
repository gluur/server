# Milestone 0, offline part

2026-12-25. Read from crate sources and built on the build machine. Nothing here was measured on a card yet.

## Toolchain

- Rust 1.101.0, pinned in `rust-toolchain.toml`. `tools/setup-build-machine.sh` prepares everything under `/home/claude/nk`,
  `tools/build.sh` builds for the PC and the SG2002 side by side.
- Linking uses Rust's own `rust-lld` and the musl files that come with the toolchain. The result is fully static.
- `ring` has some C. For that, Debian's riscv64 gcc is unpacked (not installed) under `/home/claude/nk/cross-riscv64`.
- The files are built for plain rv64gc and ran under `qemu` with the vector unit switched off.

| Static riscv64 program | Size |
|---|---|
| `tokio` with a TCP listener | 0.47 MB |
| the same with `axum` | 0.73 MB |
| the bench: `tokio`, `rustls` with two crypto providers, `str0m`, Argon2id | 3.9 MB |

The budget is 10 MB.

## TLS: `rustls` with `ring`

| Provider | Result |
|---|---|
| `ring` 0.17 | **Chosen.** Builds and works. Some C and assembly, no TLS library. |
| `rustls-rustcrypto` 0.1.0-pre.0 | Builds and works, no C. Its own README says not to use it in production. In the bench for comparison only. |
| `aws-lc-rs` | Compiles, but does not link here: its C code picks up glibc headers. It would need musl headers. Not pursued. |

`rustls` 0.23 marks its `ring` provider as deprecated because it has no post-quantum key exchange. That is not a weakness today,
but recorded traffic could be decrypted by a future quantum computer. Look at it again before the first public release:
either build `aws-lc-rs` with musl headers or add X25519MLKEM768 as an extra key exchange.

## WebRTC: `str0m` 0.26

- Crypto is a set of traits (`str0m::crypto::CryptoProvider`). AES-CTR and HMAC-SHA1 are separate traits, and one provider can be
  set per connection.
- Its ready-made "pure Rust" provider, `str0m-rust-crypto`, is not free of C: it switches on certificate generation in the DTLS
  crate `dimpl`, and that needs `aws-lc-rs`. We have our own provider in `crates/gluur-rtc/src/crypto.rs`, on `dimpl` with
  RustCrypto. It is checked against the vectors of RFC 3711 and RFC 2202.
- **AES-CTR with SHA-1 is never chosen by default.** `dimpl` prefers AES-256-GCM, then AES-128-GCM, and has no setting for it. Browsers
  offer GCM, so our engine would never be used. We carry a copy in `vendor/dimpl` with one added setting,
  `srtp_profiles`, and offer only AES128_CM_SHA1_80, which every WebRTC browser must support.
- **Using the engine in batches.** Our driver protects up to 16 whole packets per call, while `str0m` asks for encryption and
  authentication separately, packet by packet. Both calls together contain all the driver needs: key, counter block, packet and rollover
  counter. So the provider for the SG2002 can leave the packet plain, note these values, and the sender protects a whole group just
  before it goes out. A packet for which this did not happen must not be sendable; the types have to make sure of that. To be built in milestone 2.

## Bench for the card

`out/riscv64/gluur-bench`, built with `tools/build.sh -p gluur-bench`. Also in the shared notes folder.

    ./gluur-bench             # everything, about a minute
    ./gluur-bench tls ipc     # only these parts: tls srtp rtc ipc idle password

It runs from any folder, writes no files, needs no root, and uses only 127.0.0.1. The `password` part uses up to 64 MB for a few
seconds, but skips settings that would leave less than 20 MB free.

| Part | Question it answers |
|---|---|
| `tls` | How fast can we send and receive (ISO uploads), and what does a login cost? |
| `srtp` | Cost of AES-CTR and SHA-1 in software, per packet |
| `rtc` | Cost of a packet in `str0m`, with software crypto and without any. The second is what is left when the engine does the crypto. |
| `ipc` | Cost of handing a picture from the video role to the web role: socket, mapped memory, or shared memory through read and write calls |
| `idle` | Memory of a waiting `tokio` and `rustls` process |
| `password` | Time for Argon2id with different memory sizes |

57 pictures per second of 40 kB are about 2050 packets per second, so a packet may cost at most 0.49 ms in total,
including the send call.
