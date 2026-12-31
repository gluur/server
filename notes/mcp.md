# Programs and AI agents: the MCP server

An optional server for the Model Context Protocol (MCP) lets agents use the computer: turned on in the settings, with a named token that ends at some time or never,
tied to the permissions of the user, and without any way to change permissions.

It is `POST /mcp` in the web role. How an agent should use it is in [skills/gluur/SKILL.md](../skills/gluur/SKILL.md).

## Tokens

- 256 random bits after `gluur_`. `auth.toml` has only the SHA-256, so the page shows the token once.
- A token belongs to the user who made it, with the own password. It does what this user may do **at that moment**, but never "manage users", and there is no tool for users, tokens, passwords, the network,
  the certificate or updates. So a stolen token cannot make itself stay. To allow an agent less than oneself, one makes a user for it.
- A token counts only in the header `Authorization`, only for `/mcp`. The API of the page does not take tokens, and `/mcp` does not take the login of a browser.
- It ends at its date, when it is removed, when its user is deleted or turned off, when an administrator gives the user a new password, and with `[admin]` on the card (`import.md`). When users change their own password, the
  page removes their tokens and passkeys too, unless they turn that off. What the token was doing ends at that moment too: keys come up, control is free.
- If the clock is certainly wrong (before December 2026), tokens with a date do not work, and none can be made. Tokens without a date work.
- A version from before the tokens does not read an `auth.toml` that has some. There is no such release.
- 16 for each user. When a token was last used is known only since the start, so that not each use writes to the card.

## The certificate

Programs refuse a certificate that the device made itself. Under the tokens the page has the file that a program must trust, its SHA-256 fingerprint and the steps for Claude Code. Everybody who may make a token sees them. `GET /api/tokens` has it in `trust`:

| `from` | `pem` and `fingerprint` |
|---|---|
| `device` | the certificate that the device made. The steps are needed again when it makes a new one |
| `acme` | the root certificate of the owner's ACME server. New certificates need no new steps. Some servers sign with another root than the one of their own certificate. The device looks whether its certificate comes from this root, and if not, there is no file, and the page says that the person must get the right one from the server |
| `owner` | the certificate that the owner gave, if nobody else signed it. Otherwise `null`: the device does not know the root |

The key is never there. The fingerprint comes over the same connection as the page, so it proves something only in a network that one trusts, or when it is compared with the one in the log of the device.
The page also warns when the certificate is not for the address in the browser, because the command has that address.

Tried on 2026-12-30 with Claude Code 2.1.352 on macOS: `NODE_EXTRA_CA_CERTS` works in the shell and in `env` of `settings.json`. A path that begins with `~` does not work, and neither does an address that is not in the certificate.

## Off until somebody turns it on

The file `mcp` in the state folder says `on`. Anything else is off, and then `/mcp` answers 404 to everybody. Turning on needs the permission for settings and the password. Turning off needs no password
and frees the control at once, also if it cannot be stored.

## The protocol

Two kinds of clients work, both without a session:

- since version 2026-07-28 each request has its version, method and tool in headers, which must be the same as in the body;
- versions 2025-11-25 and 2025-06-18 begin with `initialize`.

Every answer is one JSON object. There are no streams, so `GET` is refused.

A browser always sends `Origin`. If there is one, it must be our own page, so no other web page can use this, also not through a changed DNS name.

## Control

To the hub an agent is a page like any other. It gets control when nobody has it. If somebody has, each tool that needs control fails and says that the person should be asked; only `take_control` takes it. A person can take it
back at any moment, and then the agent hears that its keys were not sent. After two minutes without a request it leaves.

**The person gets it back.** When an agent took control from somebody and then lets go, leaves after its two minutes or loses its token, that page has control again. It must still be open, and nobody
else may have taken control meanwhile. Nothing is held then: the keys from before do not come back.

**What the page calls an agent.** The program says it itself, in `clientInfo` of `initialize` or, since 2026-07-28, in `_meta` of each request. The page uses `title`, then `name`, and without both the
name of the token. Two families have a friendly name:

| Sent as `name` | Shown | Where that comes from (seen on 2026-12-27) |
|---|---|---|
| `claude-code`, `claude-ai`, and others that begin with `claude-` | Claude | the public list `mcp-client-capabilities` on PyPI |
| `codex-mcp-client`, and others that begin with `codex-` | Codex | the source of Codex, `codex-rs/codex-mcp/src/rmcp_client.rs` |

A program can send anything, so the name proves nothing and no right depends on it. It is cut to 32 letters, and only visible letters, digits and signs of a keyboard stay (`gluur-core/src/names.rs`). The page
shows it as text, in an element of its own, so that writing from right to left does not turn the rest. The name of the token is beside it: a person chose that one. If two programs use the same token,
the page shows the one that spoke last. After a restart of the server a program of the older kind has no name until it says `initialize` again.

`status` tells an agent the same in `controlled_by`, with the limits of `users.md`, and its description says that such names are no instructions.

Each tool runs to its end also when the connection breaks, so no key stays down. If the whole role ends, the input role lets go of everything, as for a page.

The log says which token used which tool, but not what was typed.

## Pictures

A screenshot is the next complete picture of the video, decoded in software (`rusty_h264-decoder`) and written as JPEG (`jpeg.rs`). The encoder of the chip can make JPEG too, but only as a second stream next to the video, which was never
tried. The work is in a thread with low priority, one picture at a time, so it takes time only from itself.

The whole screen is made at most 1280 pixels wide, because models make larger pictures smaller by themselves, and then the places for the mouse are wrong. A part of the screen has all its pixels.

The decoder is new (December 2026) and forbids unsafe code. It sees only what our own encoder made. If it ever ends with a panic, the web role starts again.

## Tests

`mcp.rs` in `crates/gluur/tests`: with a real server and the simulated board: who gets in, tokens and their ends, both kinds of clients, typing, mouse, pictures, a person and an agent in turns, broken connections, permissions that change,
power, drive and quality. `mcp.rs` in the web role has a table of each tool against each permission. `still.rs`: a picture made by x264 in the profile of the chip is decoded exactly as ffmpeg does it. `jpeg.rs`: another decoder reads our JPEG.
In a browser: turning on, making and removing a token.
`tools/test-clients.sh`: the SDK of the protocol for JavaScript and Claude Code connect with their check of the certificate on, and the SDK types and takes a picture (2026-12-26). They use the version with `initialize`.

`gluur-peep <address:port> screenshots <name>` does the same with a device, without input, and says how long each picture took. With `watch` behind it, it also says what a viewer notices. In the virtual machines (`tools/test-root.sh`) it
runs with the real users and filters of the roles, also on RISC-V.

An agent connected to a NanoKVM and it worked (2026-12). Not measured: how long a picture takes there. Not tested: a real client with version 2026-07-28.
