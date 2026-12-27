# Milestone 1: the server with a simulated board

Date: 2026-12-25. Everything here was tested on a Linux PC, nothing on a device yet.

## What works

- One program, four processes: the starter, web, video and input. A role that stops is started again, and open pages go on.
- First start with a setup code (removed on 2026-12-26), then a password (Argon2id). Wrong tries are delayed. Sessions can be listed and ended.
- HTTPS only (TLS 1.3), with a certificate made at the first start.
- Live picture over WebRTC. When it has no picture after 1 second, H.264 comes over the WebSocket until it has one. After 6 seconds the page gives up WebRTC, and says why. The log of the server says the same, and whether any packet over UDP came from the browser.
- Keyboard, mouse, touch, keys such as Ctrl+Alt+Del. Held keys are released when the page goes away. A modifier whose release the browser never reported, as with the shortcuts of macOS, is released at the next key, click or movement.

## How it was tested

| Test | What |
|---|---|
| 41 unit tests | messages, crypto test vectors, logins, H.264 bits, hostile input to the parsers |
| 11 tests of the whole program | setup, login, wrong password, session end, pictures by both ways, input, restart of roles, hostile input to roles |
| 3 tests in Chromium 156 | all screens, keys, mouse, touch, phone size, blocked WebRTC; no errors in the console |

`cargo fmt`, clippy with warnings as errors, `cargo deny` and the type check of the page pass.

Not tested: Firefox, Safari, a real phone, a real network with loss, long runs, and the program on riscv64 beyond `--version` in an emulator.

## Sizes

Program for the card: 4.6 MB, static, page included. Memory on the PC without viewers, private part per process: starter 0.2 MB,
web 0.4 MB, video 1.6 MB, input 0.2 MB. To be measured on the card.

## Limits

- No MJPEG, so a browser with neither WebRTC nor WebCodecs shows no picture.
- Text typed on a phone assumes a US keyboard layout on the computer.
- Before the setup, everybody who can reach the page can do it. `import.md` says how to prevent that.
