# Certificates from an ACME server

An owner who has an ACME server in the own network, such as step-ca, can let the device get its certificate there. The device also gets the next one by itself. Under **Settings**, **Device**, **Certificate**, **Use an ACME server**.
Only administrators can do this, with their password: another certificate, or a server that is not theirs, could be used to read the logins of all others.

Let's Encrypt does not work this way. It gives no certificate for `.local` names or private addresses, and the proof that we have needs a device that the internet can reach.

## What the owner does

1. Type the address of the server, such as `https://ca.example.org/acme/acme/directory`, and the names for the certificate, at most 10. IP addresses work if the server takes them.
2. The device asks the server for its root certificate, and the page shows the SHA-256 fingerprint. **Compare it with the one at the server.** A file with the root certificate works too. The device trusts it for this server only.
3. The device gets a certificate and uses it at once. If something fails, the page says what, and nothing changes.

The server must find the device under each name, on port 443. Many servers cannot find `.local` names. The device finds the server with the name server of its network, and not with mDNS, so the address of the server cannot end with `.local`; an IP address works.
Browsers accept the certificate only when they trust the root certificate too. That is done on each computer, not here.

"More" has what few servers need: a contact address, the number and key of an account at the server (external account binding), and a tick for its terms of service. The key is never shown again.

## Who does what

| Process | What it does | What it does not have |
|---|---|---|
| web | makes the key of the certificate and the request, shows the proof, checks and stores the result | connections of its own |
| `acme`, user 8108 | talks to the server, for one job, and ends after 5 minutes at most | files, devices, the key of the certificate |
| the starting process | starts the other one, at most 8 times in 15 minutes | |

`acme` opens one connection, and a second filter of the kernel then takes the right to open others, before it reads anything from the server. So the whole work must fit in one connection that stays open. A server that closes it after each answer does not work, and the page says
so. It connects to private addresses, but never to the device itself, also not by its address in the network. The addresses in the answers must be at the same server.

`crates/gluur-acme` is our own client, because the ones that exist bring their own HTTP library or other cryptography. It has RFC 8555, with the parts of RFC 8737, 8738 and 9773 that are needed here, and only `ring` for signatures. Answers have limits for size and time.

## The proof

TLS-ALPN-01 (RFC 8737): the server connects to port 443 and asks for the protocol `acme-tls/1`. The web role answers with a certificate for only that name, which has the right sum in it. It does so only while a request is open, and only for that protocol and that name. Nothing is
said over such a connection. No other port must be open.

## The next certificate

- It is due after two thirds of the life of the old one, or earlier when the server says so (RFC 9773). The device looks every hour, without writing anything.
- From one certificate to the next one that nobody asked for there is at least a sixth of what is left of its life, from half an hour to a day, whatever the server says. This does not hold for a person at the page. The device does not remember it after a restart.
- After a failure the next try is a quarter of an hour later, and then after twice the time, up to 6 hours. If the server wants a longer wait, that counts, up to a day.
- The old one stays as long as it is valid. The page warns when half of the rest is over. After its end the device uses the certificate that it made itself, and goes on trying.
- Without the right time nothing happens, because the dates of certificates mean nothing then.

A certificate with a life of some hours works, but each new one is written to the card. One that is valid for less than 45 minutes is refused: it would end before the next one may come.

## The file

`acme.toml` in the folder of the web role, for that user only: the address, the root certificate, the names, the keys of the account and of the certificate, and the certificate. It is written in one step, and only when there is a new certificate that works. So after a power cut
the old one is there or the new one.

These end the work with the server and delete the file: a certificate that somebody uploads, **Delete** at the certificate, a certificate in `gluur.toml` on the card, and a factory reset.

## The API

`GET /api/acme` says what is set and how it goes. `POST /api/acme` with `address`, `names`, `contact`, `outside` (`[number, key]` or `null`), `root` (PEM or `null`), `terms` and `password`: with `root: null` the answer is only the root certificate of the server and its fingerprint.
Otherwise the work begins, `busy` is true until it ends, and then `worked` is true or `problem` says why not.

## Tests

`cargo test -p gluur-acme` and `cargo test -p gluur --test acme`, with a server that stands for the real ones and does many things wrong. `tools/test-acme.sh` does the main parts with the real programs Pebble and step-ca, in a network of its own in which there is nothing but this computer: a certificate, the next one before the end, a refused name, a failed proof, a wrong root, and a server that is away and comes back.
It downloads nothing: put `pebble`, `step` and `step-ca` into the folder `acme` of the build machine first.
