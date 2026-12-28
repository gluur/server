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

- **An update is one file that the owner uploads.** The device does not look for releases by itself (since 2026-12-27 it can, if the owner turns that on, and since 2026-12-28 one button gets the new version from GitHub, see `system-updates.md`): it opens no connection to the internet, and there are no
  releases yet.
- The file has a list (version, boards, files with SHA-256) with a signature over it (ECDSA, P-384, SHA-384). Nothing but the length is read before the signature is checked.
  The exact form is in `gluur-update/src/package.rs`.
- The version must be newer than the one that runs, so a stolen login cannot bring back an old hole with an old file. Going back is possible only to the one version before,
  with the password.
- A new role `update` runs only during an update. It gets the file as a stream from the web role and sees only the folder of the versions. It stays the user root,
  because root starts what it installs, but it has none of the special rights of root, and the same filter as the others.
- **The program in the image starts the versions and is never replaced.** So the way back does not depend on the new version:

  | What happens to a new version | Then |
  |---|---|
  | it starts cleanly, see `system-updates.md` | it stays |
  | it is not ready within 3 minutes | the old one comes back |
  | it ends by itself or does not start | the old one comes back at once |
  | the power goes twice before it is ready | the old one comes back |
  | its files are damaged | the old one, or the one in the image |

- Before another version starts, all processes of the old one must have ended, because two must not use the video hardware. After 20 s they are killed.
- `--versions <folder>` turns this on. Without it there is no launcher and no update.
- **There are two keys**, both with the owner: one for daily use, one offline. Either is enough. An update can end the other key, never the one that signed it. That is
  written into `retired` beside the versions, so it also counts for the older versions on the device. How the owner makes and uses the keys: `signing-keys.md`.
- `gluur-sign` puts updates together around a signature that was made elsewhere. It never reads a key of the owner.
- A released program takes no other keys than the built-in ones. The option `--update-key` exists only in builds for tests (`out/test/`, feature `test-keys`).
- A folder of versions or images that is missing, damaged or read-only does not keep the server from starting. The page says what is missing.

**Rules for later versions.** The launcher in the image may be older, so `gluur serve`, the texts in `link.rs` and the options in the image must stay valid. A version must leave the
files in the state folder so that the one before can still read them.

## Tests

| What | Where |
|---|---|
| Each byte of an update changed, and cut at each place; strange lists with a good signature; another key, board, older version | unit tests |
| Wrong answers of a passkey: another site, port, purpose, key, person not checked, twice, too late, a copy of a key | unit tests |
| Upload, trial, keeping without a person, not ready in time, a power cut before and after, going back and forward, three programs that do not work, no process left | `tests/update.rs`, not as root |
| Certificate, making a passkey, logging in with it, without a finger, removing it; an update and back | `tests/browser.rs`, with a simulated phone |
| Update, broken update, `kill -9` as in a power cut, owner of the files, no process left; the role cannot do what it must not | `tools/test-root.sh`, as root |

**Not tested:** real phones, security keys and Windows; a certificate that a browser really trusts (the tests ignore certificate errors); RSA answers; a real power cut on a real disk;
the time of an update and the memory of the launcher on the card; an update while the video hardware runs.

**Explained later:** now and then a short start in `tools/test-root.sh` printed no setup code. That was the script: it could still read the log of the server before, because the
new one emptied it a moment later. With only those lines, 4 of 300 tries went wrong, and none after the fix.

## What an update covers

This file is about the server. For the whole system, see `system-updates.md`. The keys that sign releases exist since 2026-12-27 and are built in, see `signing-keys.md`.

## Partitions

- Both folders are options: `--images` and `--versions`. The file system must be one of Linux with owners and rights (not FAT or exFAT), without `noexec`. `nosuid,nodev` are fine.
- Give each its own folder **below** the place where the partition is mounted. When it is not mounted, that place must be one that cannot be written, as in a read-only system.
  Otherwise the server would make the folders there.
- **The versions stay beside the state, on the system partition,** which should have 32 MB to spare. The partition for data gets only the images. When their partition is lost, the version of the image runs. It may have holes
  that were closed long ago, and it does not know which key was ended. The partition with images is written with gigabytes and is the most likely one to break or to be full.
- If an update does not fit, it is refused before anything is removed, and the page says that there is not enough room. 4 MB always stay free for the state. The server never
  looks for another place by itself.
- Uploads of images leave 64 MB of the partition for data free.

## Versions

The version is the last Git tag, `v` and a version as in SemVer: `v0.1.0-dev.2`. `build.rs` in `gluur-update` asks Git when it builds, and `Cargo.toml` counts only without Git. It says 0.1.0-dev, which is
older than all tags of 0.1.0.

- The order is that of SemVer: 0.1.0-dev.2, 0.1.0-dev.10, 0.1.0.
- What `git describe` calls `v0.1.0-3-g1a2b3c4` is 0.1.0+3.g1a2b3c4 here. With the `-` it would be older than 0.1.0, and `v0.1.0-dev.1-3-g...` would be newer than 0.1.0-dev.2. `tools/build.sh` adds `dirty` when
  something was not committed.
- An update must have the version of a tag, without a `+`. `gluur-sign` and the device refuse others.
