# Milestone 6: passkeys and signed updates, in the simulation

Date: 2026-12-25. **No device was touched, and there is no real signing key.** Everything ran with the simulated board: on the build machine, in headless Chromium,
and as root in virtual machines (x86-64 and riscv64). All keys in the tests are made for the tests.

## Passkeys

- A passkey replaces the password. So the server accepts only answers for which the key checked the person (finger, face or PIN).
  The password always keeps working.
- Browsers allow passkeys only under a name with a certificate they trust. The page says so when it was opened with a number.
- A new passkey needs the password again, not only a login. Removing one ends the sessions that it opened. At most 16.
- A changed password does not remove passkeys. The settings show them all.
- Each question of the server counts once, for 3 minutes, and for one purpose. The server remembers only questions that were answered well, so strangers cannot fill
  its memory. Wrong answers count as guessing, like wrong passwords.
- The browser's origin, the name, the kind of request, and the counter of keys that count are checked. The maker of the key is not asked for.
- P-256, Ed25519 and RSA with 2048 bits. The check is ours (`passkey.rs`); the signatures are checked by `ring`.

## Certificate

- The owner can give a certificate and its key as PEM files, with the password. New connections use it at once. The way back to our own one is in the settings too.
- One that does not work is refused, and one that breaks on the disk later does not keep the server from starting: then our own one is used.
- **Not there: ACME.** The web role cannot make connections, and that should stay so. It needs a decision who may.

## Updates

- **An update is one file that the owner uploads.** The device does not look for releases by itself: it opens no connection to the internet, and there are no
  releases yet.
- The file has a list (version, boards, files with SHA-256) with an Ed25519 signature over it. Nothing but the length is read before the signature is checked.
  The exact form is in `gluur-update/src/package.rs`.
- The version must be newer than the one that runs, so a stolen login cannot bring back an old hole with an old file. Going back is possible only to the one version before,
  with the password.
- A new role `update` runs only during an update. It gets the file as a stream from the web role and sees only the folder of the versions. It stays the user root,
  because root starts what it installs, but it has none of the special rights of root, and the same filter as the others.
- **The program in the image starts the versions and is never replaced.** So the way back does not depend on the new version:

  | What happens to a new version | Then |
  |---|---|
  | somebody logs in and the page connects, within 10 minutes | it stays |
  | nobody does | the old one comes back |
  | it ends by itself or does not start | the old one comes back at once |
  | the power goes twice before anybody looked | the old one comes back |
  | its files are damaged | the old one, or the one in the image |

- Before another version starts, all processes of the old one must have ended, because two must not use the video hardware. After 20 s they are killed.
- `--versions <folder>` turns this on. Without it there is no launcher and no update.
- `gluur-sign` packs and signs. It makes keys for tests only by name; nothing in it knows a real one.

**Rules for later versions.** The launcher in the image is old, so `gluur serve`, the texts in `link.rs` and the options in the image must stay valid. A version must leave the
files in the state folder so that the one before can still read them.

## Tests

| What | Where |
|---|---|
| Each byte of an update changed, and cut at each place; strange lists with a good signature; another key, board, older version | unit tests |
| Wrong answers of a passkey: another site, port, purpose, key, person not checked, twice, too late, a copy of a key | unit tests |
| Upload, trial, keeping, going back and forward, too late, three programs that do not work, no process left | `tests/update.rs`, not as root |
| Certificate, making a passkey, logging in with it, without a finger, removing it; an update and back | `tests/browser.rs`, with a simulated phone |
| Update, broken update, `kill -9` twice as in a power cut, owner of the files, no process left; the role cannot do what it must not | `tools/test-root.sh`, as root |

**Not tested:** real phones, security keys and Windows; a certificate that a browser really trusts (the tests ignore certificate errors); RSA answers; a real power cut on a real disk;
the time of an update and the memory of the launcher on the card; an update while the video hardware runs.

**Not explained:** twice (once before this milestone), one of the 8 short starts in `tools/test-root.sh` on x86-64 printed no setup code within 10 s. Afterwards it did not
happen in 1200 starts on the build machine, 410 in virtual machines and two more complete runs. The test now shows everything the server wrote when it happens.
