# SSH and the password of root

An administrator turns SSH on and off in the settings of the page. The user `root` of the system has the password of the first administrator. Both are only there
when the system around the server asks for it with the first and the last of these options:

| Option | What it is |
|---|---|
| `--system-settings DIR` | the folder with the files for the system |
| `--system-keys FILE` | optional: a file with keys for root that are built into the image. See below for what counts |
| `--system-changed PROGRAM` | applies them; runs as root without arguments, gives 0 if it worked, and ends within 30 seconds |

Without them the page shows nothing, and root's password is left alone. That is so on Raspberry Pi OS, which has its own users and SSH.

## The files

| File | Content | If it is missing |
|---|---|---|
| `ssh` | `on` or `off` | on if there is a key for root: a file `authorized_keys` in the folder, or the one of `--system-keys`. Otherwise off |
| `root-password` | `$6$rounds=N$SALT$HASH`, or `!` for no password; mode 0600 | no password |

A file with keys counts if it has at least one public key and no wrong line. Empty lines and comments are fine. Options before a key are wrong, as in the import.

`ssh` and `root-password` have one line with a line end. Anything else in `root-password` counts as `!`, and the server replaces it by that when it starts. For the program such a file is an error, and so is `on` with neither a key nor a password of root. Its longest run is about 27 seconds. In `ssh` anything else counts as off. N has six digits, the salt 16 characters and
the hash 86. A file is replaced in one step: written beside the old one, synced, renamed.

## Who does what

The web role hears passwords and has no other rights. It makes the hash, and can send exactly four messages: SSH on, SSH off, root has this hash, root has no password.
The starting process runs as root. It checks the form, writes the file, starts the program and says how it went. The password itself never leaves the web role. Neither
it nor the hash is in the log, on a command line or in an environment.

The program runs in its own session and sees the file system as the rest of the system does. Otherwise an SSH server that it starts would live in the private view of
our server and end with it. It gets only `PATH`. After 30 seconds it is killed with everything in its process group. If another change comes while it runs, it runs once more after that. It
also runs once at each start of the server, because the power may have gone between a file and the program.

This has a price. Without it, somebody who takes over the web role through a mistake in our program has the rights of every user, but not the system. With it, they can set
their own hash and turn SSH on, and so become root. The starting process cannot tell their message from a real one. The log shows it, and the plan accepts it. A system
without the two options does not have this problem.

## Whose password it is

- The first administrator is the user of the setup, or the one in `[admin]` of `gluur.toml`. `auth.toml` has the id, so another name changes nothing.
- Root gets the password when it is set: at the setup, by the user, by another administrator, and in the import. If root has none, it gets it at the next login with the
  password, or when that user turns SSH on with it.
- If that user is deleted, disabled or no longer an administrator, root has no password from then on. The place never moves by itself. An administrator can take it in the
  settings with the own password.
- If the same user is an administrator again later, the next login with the password is enough.

`auth.toml` also has the salt of the hash that root should have. The web role compares it with what the starting process found in the file. If they differ and it does not
have the hash any more, root gets no password. So an old password does not stay after a power cut, a restart or a failed update. An older version of the server drops
these lines, with the same result.

If a hash cannot be stored or the program fails, the password of the page changes all the same, and root gets no password. When even that cannot be stored, because the
disk does not take anything, the old one stays until it can: the server tries again after 1 minute, then after twice the time, up to once an hour, and at each start.

## Turning it on and off

- Only administrators see it. Turning it on needs the own password or an own passkey again. Turning it off needs neither, so that it is quick.
- It does not turn on if nobody could log in: no key and no password of root.
- If the system does not confirm that it is on, it is turned off again. If it does not confirm that it is off, the page says that SSH may still run.
- It turns itself off when nobody can log in any more: root loses the password while there is no key. An administrator has to turn it on again later. So an update that
  failed, or an import with only `password_hash`, can turn it off.
- A new password for root, or none, also ends open SSH connections, those with a key too. The program does that.
- Tokens for programs and MCP cannot reach it.
- SSH does not ask for a login code or a passkey. Whoever has the password of the first administrator and reaches the SSH port can change everything.

## The cost of the hash

The system can only check hashes that its C library knows, so this is SHA-512-crypt and not Argon2id. N is 100,000. The aim is about one second on the SG2002, but nobody
has measured it there. On the build machine it takes about 1.5 times as long as our Argon2id, which takes 0.72 s on the card, so about one second is likely. `gluur-bench password` measures it. The
hash is only made when a password is set, or once at a login when root has none.

SHA-512-crypt needs little memory, so guessing with graphics cards is much faster than with Argon2id. That matters only to somebody who can read `root-password`.

## Tests

- `crates/gluur/tests/ssh.rs`: the rules above with a script as the program, which works, fails or hangs; damaged and missing files; a power cut between file and program;
  a version in between that knows nothing of root. `openssl passwd -6` makes the same hashes.
- `crates/gluur/src/import_tests.rs`: a power cut before each step of an import leaves root with the new password.
- `crates/gluur/tests/users.rs`: no single permission is enough, and neither are all but one.
- `tools/test-root.sh`: as root in a virtual machine: owners and modes, and what the program sees.
- In a browser: turning on with the password and with a passkey, off, a system that fails, and taking the place.

Not tested: a real SSH server, the image and a board.
