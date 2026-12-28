# Users and permissions

There can be several users, each with selectable permissions.

## Who may do what

| Permission | What it allows |
|---|---|
| `watch` | the screen |
| `input` | keyboard and mouse, also pasted text |
| `power` | the power and the reset button |
| `drive` | insert and eject images |
| `images` | upload and delete images |
| `settings` | network, clock, the screen on the device, programs, and the choice of the video |
| `updates` | install a version and go back |
| `users` | add, change and delete users |

`input`, `power` and `drive` always bring `watch` with them. The page offers three sets: Viewer (`watch`), Operator (`watch`, `input`, `power`, `drive`) and Administrator (all), or
single permissions. The device knows no sets: an administrator is somebody who has everything. Everybody cares for the own password, passkeys and logins, and sees only those.

- Only an administrator changes the certificate. With one whose key somebody else has, that person could sit between the device and an administrator and read the login. Who has `settings` sees it.
- `settings` is still a permission for people whom you trust: it can lead the device into another network.
- The first user comes from the setup and is an administrator.
- The video choice needs `settings` and also control of the computer, because it is the same for all viewers. So an operator cannot change it.
- A page gets control by itself only if its user has `input`. Others with `power`, `drive` or `settings` can take it. Whoever may only watch never has it.

**Who sees the name of whoever controls the computer:** everybody who could take control sees that somebody has it. The name of a user is only for people with `users`, and for that user.
Others read "Somebody else controls the computer", because the list of users is not for them either. What a program calls itself is no secret, so all of them see it. The name of its token,
which a person chose, is again only for people with `users` and for its owner. The web role decides this, and the page never gets a name that it should not show.

On a board without power control, `power` does not exist: the page does not offer it, a request with it is refused, and nobody can press anything. Whoever gets everything else is an
administrator there, and is stored with all permissions, so the file means the same on another board. If the file comes from a board with buttons, all users keep their login, and only an
administrator is one afterwards. The others lose `power`, also for later.

## Rules for managing users

- It needs the own password, each time.
- Nobody gives more than they have, and only an administrator gives `users`.
- Nobody changes a user who may do something that they may not. Otherwise somebody with `users` could set a new password for an administrator and log in with it.
- They can turn off the login codes of another user, who for example lost the phone, see `codes.md`. A new password alone does not do that.
- The first administrator has another meaning only for the system: `root` has the same password, see `ssh.md`. SSH is for administrators, who have every permission.
- The last enabled administrator cannot be deleted, disabled or made less.
- Whoever changes the own password can remove the own passkeys and tokens with it. The page offers that and has it turned on, and `POST /api/password` does it unless `others` is `false`. Login codes and SSH keys stay.
- A new password from somebody else also removes the passkeys and the tokens for programs of that user, because whoever knew the old one may have added one.

## Guessing passwords

`auth.rs` and `known.rs`. There are two delays, and neither lasts for ever:

- **For each address:** 3 wrong tries are free, then the time doubles from 1 second to 5 minutes. IPv6 addresses count as one for each /64.
- **For each user, from all new addresses together:** after 10 wrong passwords there is one try in 30 seconds, until an hour passes without a wrong one. So whoever has many addresses gets
  about 120 tries in an hour for one user.

The second one does not count

- at an address where this user logged in during the last 30 days, with a password or a passkey, and at the last one before that, however old it is,
- for passkeys,
- for somebody who is logged in and types the password again.

A name that nobody has gets slow in the same way, so this does not tell who exists. Of the 4 logins that can wait for their check, new addresses get only 3.

The addresses are in `known.toml`, readable only for the server: the id of the user, the address (or the /64), and the time of the login. There are at most 16 for each user, and they go with
the user. When it is lost or damaged, no address is known
until the next login there. That is so after the update to the first version with this list too. The wrong passwords are only counted in memory, so after a restart 10 are free again. Before the clock is right, no address is too old.

What stays: during such an attack somebody at a new address and without a passkey competes with the attacker for the one try in 30 seconds, and can need many. Behind a proxy all people have
the same address, so there only the first delay works, and it is the same for all of them.

## Places for pages

8 pages can be open, with those of programs. A user who is no administrator has at most 4 of them. When all are taken, a new page of an administrator still gets in, and another one goes: first
one of a user who is no administrator, first one without control, first of whoever has the most, first the oldest. That page says so and does not come back by itself. A program does not
take the place of others, also not one of an administrator.

## Where it is checked

`crates/gluur-web/src/http.rs` has one table of all requests, each with what it needs. The table makes the routes, so a request that is not in it does not exist. The messages of an
open page have the same in `live.rs`. The rights are read again for each request.

A change takes effect at once. It ends open pages, uploads and updates of that user, and with a page its video, held keys and control. When only the permissions or the name changed, the
login stays and the page comes back by itself with the new rights. A disabled or deleted user, or one with a new password, is logged out. A request whose body arrives slowly is
checked again after it.

The other roles cannot check users: they only know the web role. They check what they always did, for example that no press is longer than allowed. So whoever takes over the web role
has the rights of every user. That was so before too. With the options for SSH they can also become root, see `ssh.md`.

## Logging in

- A name that nobody has, a disabled user and a wrong password give the same answer after the same time.
- If there is only one user, the name may be empty. That is for the owner from before there were users, who has no name.
- Wrong tries still delay only the address they come from, 5 minutes at most, so a stranger cannot lock out a user from elsewhere. A right login now forgets the wrong tries only for the
  same user. Otherwise a user could log in after every third guess at the password of an administrator, and guess for ever.
- Each user can have 16 logins at once. There can be 32 users.

## The file

`auth.toml` had one password and the passkeys. At the first start it gets the users, and the owner becomes the administrator `admin` with the same password and passkeys. The file is replaced
in one step.

It still has the old fields too, for the first administrator. When an update fails its trial, the version before comes back and must read the file. In that version only this administrator
can log in, and a new password there drops the other users.

## The way back when all administrators lost access

It needs the card in hand: the `[admin]` part of `gluur.toml` on the configuration partition, see `import.md`. It works also when the list of users is damaged.

## The log

It has who logged in, from where, and who did what with power, drive, images, video, network, certificate, updates and users. It never has passwords or keys, and for a failed login not
the name either, because people type their password there by mistake.

## Tests

- `crates/gluur/tests/users.rs` has a table of every request against every permission, written by hand. The test fails when a request is missing from it. `live.rs` has the same for the
  messages. Both run through all permissions one by one.
- Also there: a change ends video, keys, an upload and a slow request at once.
- In `auth.rs`: moving the old file, also after a second start and for the version before; the rules above; the same time for an unknown name.
- In a browser: adding, changing and deleting a user while that user watches.
