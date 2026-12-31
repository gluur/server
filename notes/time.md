# The clock

A device without a battery for its clock starts with a wrong time. Certificates, the codes from an app and the log need the right one. The system around the server sets the
clock, with NTP. The server never sets it, but it can bring the time of a browser, see below. It writes down what somebody chose, and shows how it goes.

Settings > Time shows the clock of the device in the time zone of the browser, and what the time servers say. There is no setting for a time zone: the device keeps UTC. If the clocks of the
device and of the browser are more than 30 seconds apart, the page warns, because login codes from an app fail then. It cannot tell which of the two is wrong.

## The files

**`time` in the folder of `--system-settings`,** mode 0600, written by the server and replaced in one step. After that the program of `--system-changed` runs, as for `ssh.md`.

```
ntp on
server pool.ntp.org
```

- The first line is `ntp on` or `ntp off`. Then come 0 to 4 lines `server NAME`. A line that the system does not know makes it refuse the file, also an older system after going back.
- Without the file, or without a server, the default counts: on, with `pool.ntp.org`. When somebody chooses exactly that, there is no server in the file. A damaged file counts as the default in the page.
- NAME is a host name or an IPv4 address, both also with `:PORT`, or an IPv6 address without a port. At most 253 letters.
- With `ntp off` the servers stay in the file and are not used.
- Every line ends with a line end, there are no empty lines, and the file has at most 1100 bytes. The system checks it again: with one wrong line it uses nothing of the file but
  `pool.ntp.org`. So the server refuses such a name in the page and in the import.

**`time-dhcp`,** beside it: `on` or `off` and a line end; without the file it is on, but off when `time` names servers: versions before 0.1.0-rc.7 had no such file, and whoever chose servers then did not want others. When on, the system also uses the time servers that the router gives (DHCP option 42), after those in
`time` and before its default, at most 4 in all. With `ntp off` nothing is used.

**`/run/gluur-time`,** or the file of `--time-file`, written by the system and replaced as a whole. The starting process reads it every second.

| Line | Meaning |
|---|---|
| `state synced`, `state waiting` or `state off` | a server answered, and the difference is below 1 second; not yet; nobody sets the clock |
| `checked UNIXTIME` | the last good answer |
| `server ADDRESS` | who gave it. It is the address, not the name from the other file |
| `offset SECONDS` | not used: the page compares with the browser itself |

Only the first line is always there. After each change the system begins again with only that line, `waiting` or `off`.

The page can say "Saved." and still "No answer from the time servers yet." for as long as that is so. When the NTP client of the system does not start at all, or when the image gives it
other servers of its own first, only the log of the system says that.

Without this file the server does not know whether the system reads the settings. An older image is like that, and Raspberry Pi OS, which sets the clock itself. Then the page shows only the clock.

## The time of a browser

The page sends its time with each request that changes something, as `X-Gluur-Now` in milliseconds. When an administrator logs in, the two clocks differ by more than 60 seconds, and
`/run/gluur-time` does not say that the clock is right, the server writes `clock` in the folder: seconds since 1970 and a line end. The system removes it, and sets the clock only if no time
server has set it since the start, also with `ntp off`. It then names `browser` as the server in `/run/gluur-time`, and the page says that the time is from the browser.

## Who may change it

Everybody with the permission for the settings. Programs with a token cannot. The log says who changed it, and not to which servers.

Whoever controls a time server can give the device a wrong time. NTP has no protection against that, and neither against somebody on the way. A wrong time cannot make a used code count again,
but codes from an app and the dates of tokens depend on the clock.

## In gluur.toml

```
[time]
automatic = true
servers = ["0.pool.ntp.org", "192.0.2.1"]
```

Each of the two can be left out, and then it stays as it is. An empty list means the default.

## Tests

`gluur-core/src/clock.rs`, `crates/gluur/tests/time.rs`, the import tests, and the page in a browser with a device that is wrong by an hour. The real NTP client belongs to the system, and is not tested here.
