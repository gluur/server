# Two-factor authentication

Codes from an authenticator app and recovery codes are a second step after the password. Each user turns them on for the own login.

- Codes are those of RFC 6238 as all apps have them: SHA-1, 6 digits, 30 seconds. One step before and one after also count.
- A code works once, also after a restart. An older code than the last used one does not work either.
- Turning on, off and making new recovery codes needs the password. Turning on also needs a code, which shows that the app has the key and that the clock is right. It ends the other logins
  of that user, because they had no code.
- There are 10 recovery codes of 16 letters (79 bits). The file has only their SHA-256; that is enough because nobody can guess 79 bits. Each works once. If the device cannot store that one was
  used, the login is refused.
- The key for the app must be readable in `auth.toml`, which only the web role can read. It is never in the log or in the list of users.
- A login with a passkey needs no code: the phone or the key asks for a finger, a face or a PIN itself.

## Guessing

Only who sent the right password hears that a code is needed. Wrong codes count for each user and from all addresses together, with the same delays as wrong passwords, 5 minutes at most. The right
password does not make this start again. With 3 of a million codes good at a time and 12 tries per hour, somebody who knows the password needs years.

That person could keep the app codes of the owner blocked. So recovery codes and passkeys do not wait for this.

## When the clock is wrong

The boards have no clock that runs without power. Before the time comes from the network, no code can be right. Then:

- the page says after the right password that the clock is wrong, and not that the code is;
- passkeys and recovery codes work, because they need no clock, and `[admin]` on the card turns the codes off, see `import.md`;
- somebody who manages users can turn off the codes of another user;
- the settings warn when the clocks of the device and the browser differ by 45 seconds or more;
- the device never takes the time from the browser, because then an old code that somebody saw would work again.

If the clock was ahead once and a code was used then, later codes would all be "older than the last one". So a last code from the future only blocks itself.

**The image must** get the time from the network, and should keep the last known time over a restart.

## After an update that did not work

A version from before the codes does not know them. In a version from before users, the first administrator can log in with the password alone. A version with users but without codes does not read the file
at all; there is no such release.

## Tests

`codes.rs`: the examples of the standard, once, the window, a clock that jumps, recovery codes. `auth.rs`: the login with and without, a restart, guessing from many addresses, the ways back.
`tests/login.rs`: the same over HTTPS with another program that makes the codes, and that no secret is in the log. In a browser: turning on, both kinds of login, turning off. The QR reader of a Mac read
the picture of the page. Not tested: real apps on real phones.
