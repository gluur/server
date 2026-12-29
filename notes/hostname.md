# The name of the device

An administrator can give the device another name, under **Settings**, **Device**, **Name**. It works at once and without a restart, also as an address such as `https://kvm-1.local`. The system around the
server sets the name and announces it in the network. The server never does that: it has no rights for it. It writes down the name, and the system says which one it got.

A name has letters, digits and `-`, not at the start or the end, 63 at most. An empty field means the name that the device has by itself.

## The files

**`hostname` in the folder of `--system-settings`,** mode 0644, written by the server and replaced in one step. It has the name and a line end, nothing else. Without the file, or when something else is in it,
the device has its own name. `[device] hostname` in gluur.toml writes the same file, so the last one counts.

After each change the program of `--system-changed` runs, as for [SSH](ssh.md). It must do this before it ends with 0:

1. Set the host name of the running system.
2. Remove the file of `--name-file`, or empty it, if the name in it is another one.
3. Announce the new name in the network.

It has 30 seconds. It also runs at the start of the server and after changes of other settings, so it must do nothing when the name is already right.

**`/run/gluur-hostname-default`,** or the file of `--hostname-file`, written by the system before the server starts, and replaced as a whole. The server reads it every second.

| Line | Meaning |
|---|---|
| `default NAME` | the name without `.local` that the device announces when nobody chose one, such as `gluur`. The page shows it. The host name of the system may be another one then, such as `gluur-1a2b` |

This file also says that the system does all of the above. Without it the page does not show the name, and refuses to change it. Raspberry Pi OS and older images are like that.

**The file of `--name-file`** has the complete name that is announced now, such as `kvm-1.local`, or `kvm-2.local` when another device had it first. See [screen.md](screen.md). The system writes it only when it knows that nobody
else has the name. After a change the server waits 15 seconds for it, so that the page can show the right address. Then it goes on without.

avahi adds `-2` to a name that is taken. When the name ends with `-` and a number, it counts on: `kvm-1` becomes `kvm-2`, and `kvm-9` becomes `kvm-10`. A number with a 0 in front does not count, so `kvm-01` becomes `kvm-01-2`. A name that would have more
than 63 letters is cut before the number. The server accepts exactly these as the new name. As long as there is none of them, the page never leads to the chosen name, because that can be the other device: somebody could type a password there. It shows the name that
the system says, or no address at all.

## What a new name ends

The page says all of this before somebody saves it.

| What | What happens |
|---|---|
| The old address | stops working. The page shows the new one as a link, as soon as the system says it |
| Open pages and logins | an open page goes on. At the new address everybody logs in again, because a login belongs to one address |
| Passwords and login codes | stay the same |
| Passkeys for the old address | do not work at the new one. They are not deleted, so they work again when the device gets its old name back |
| Passkeys for other names, such as `kvm.example.org` | still work |
| The address as a number | still works |
| Programs with a token | need the new address |

Nobody is locked out: every user has a password. The change asks for it, and a passkey is not enough. So whoever changes the name can log in at the new address. Somebody who only knows a passkey
needs a new password from an administrator. The page lists the own passkeys that stop working, and for other users how many.

A name that the network makes from the host name, such as `kvm-1.lan` or `kvm-1.example.org`, may stop working too. The server cannot know that, so passkeys for such a name are in the list. The router may show the old name until the device connects to the network again.

## The certificate

One that the device made itself gets the new name, so browsers warn once more. It has `gluur.local`, `gluur`, the names of the device, the chosen name, the name with `.local`, and the one that is really in use.

The names of the device stay, also when somebody chooses another name and clears it later: the default of `--hostname-file`, and the one with the chip's digits, such as `gluur-1a2b`. The server takes the second from the host name of the system, and from the
certificate that it has, because the host name is the chosen one in between. It knows such a name by `gluur-` and at least 4 hex digits. When a certificate has all names already, there is no new one: after clearing a name it usually stays as it is, with the old name in it.

It also follows when another device had the name first. Up to 0.1.0-rc.6 a device that the network knew as `gluur-2.local` had a certificate without that name. The server waits until the name has been the same for 10 seconds. While the
device keeps its name, the names from before stay in the certificate. So two devices that change places get a new certificate only once. It has 13 names at most: otherwise somebody in the network could take one name after the
other, and make browsers warn each time.

A certificate from the owner is never changed. When the owner deletes it, the one of the device has the new name.

## Which names a request may have

There is no list of names. A request that changes something must come from a page with the same name as the one that it goes to (`Origin` and `Host`). So a new name works at once, and a page under the old one cannot reach the new one.

## Who may change it

Only administrators. Programs with a token cannot. The log says who did it, and the name.

## Tests

`gluur-core/src/hostname.rs`, `cert.rs`, `crates/gluur/tests/hostname.rs`, and the page in a browser that goes from the old address to the new one, with a passkey. The part of the system is a script there. With the image of 0.1.0-rc.6 the name was changed in the page of a NanoKVM, and that worked.
