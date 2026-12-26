#!/bin/bash
# Tests the buttons on the pins of a Raspberry Pi in a small virtual machine on the build machine:
#   tools/test-gpio.sh       after tools/build.sh
# Real there: our program, its users and filters, and the GPIO interface of the kernel. Simulated by the kernel (gpio-sim): the chip.
# Debian's kernels have no gpio-sim, so this one is from Ubuntu. The first time it is downloaded; apt checks the signatures.
set -euo pipefail
cd "$(dirname "$0")/.."
. tools/env.sh
M=$NK/machine/root
D=$NK/machine/ubuntu
if [ ! -e "$D/done" ]; then
    mkdir -p "$D"/{state/lists/partial,cache/archives/partial,debs,key,root}
    (cd "$D/key" && apt-get download ubuntu-keyring && dpkg -x ubuntu-keyring_*.deb .)
    : >"$D/status"
    echo "deb [arch=amd64 signed-by=$D/key/usr/share/keyrings/ubuntu-archive-keyring.gpg] http://archive.ubuntu.com/ubuntu noble-updates main" >"$D/sources.list"
    apt=(-o "Dir::State=$D/state" -o "Dir::State::status=$D/status" -o "Dir::Cache=$D/cache" -o "Dir::Etc::sourcelist=$D/sources.list"
        -o Dir::Etc::sourceparts=/dev/null -o APT::Architecture=amd64 -o APT::Architectures=amd64)
    apt-get "${apt[@]}" -qq update
    v=$(apt-cache "${apt[@]}" depends linux-image-generic | awk '/Depends: linux-image-[0-9]/ { print $2; exit }')
    v=${v#linux-image-}
    (cd "$D/debs"
        apt-get "${apt[@]}" download "linux-image-$v" "linux-modules-$v" "linux-modules-extra-$v"
        # Only the kernel and the simulator: everything together is large.
        dpkg-deb --fsys-tarfile linux-image-*.deb | tar -xO "./boot/vmlinuz-$v" >../root/vmlinuz
        for f in linux-modules-*.deb; do
            dpkg-deb --fsys-tarfile "$f" | tar -x -C ../root --wildcards '*/drivers/gpio/gpio-sim.ko*' '*/drivers/gpio/dev-sync-probe.ko*' 2>/dev/null || true
        done
        rm ./linux-*.deb)
    for m in gpio-sim dev-sync-probe; do find "$D/root" -name "$m.ko.zst" -exec zstd -dqf {} -o "$D/root/$m.ko" \;; done
    [ -s "$D/root/gpio-sim.ko" ]
    touch "$D/done"
fi
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
mkdir -p "$W/disk"/{bin,dev,proc,sys,etc,m,t,lines}
cp "$M/usr/bin/busybox" "$W/disk/bin/busybox"
cp out/x86_64/gluur out/x86_64/gluur-peep "$W/disk/t/"
cp "$D"/root/*.ko "$W/disk/m/"
cat >"$W/disk/init" <<'INIT'
#!/bin/busybox sh
/bin/busybox --install -s /bin
export PATH=/bin
mount -t proc proc /proc; mount -t sysfs sys /sys; mount -t devtmpfs dev /dev; mount -t configfs none /sys/kernel/config
ip link set lo up
echo root:x:0:0::/:/bin/sh >/etc/passwd
for n in 1 2; do for f in /m/*.ko; do insmod $f 2>/dev/null; done; done
C=/sys/kernel/config/gpio-sim/header
mkdir $C $C/other $C/pins
echo 8 >$C/other/num_lines; echo 54 >$C/pins/num_lines
echo other >$C/other/label; echo pinctrl-rp1 >$C/pins/label
# A line that the kernel uses itself.
mkdir $C/pins/line5 $C/pins/line5/hog; echo a-fan >$C/pins/line5/hog/name; echo output-low >$C/pins/line5/hog/direction
echo 1 >$C/live
S=$(ls -d /sys/devices/platform/$(cat $C/dev_name)/*/sim_gpio23 | sed 's/23$//')
cd /t
echo "chips: $(ls /dev/gpiochip*), pins on $(cat $C/pins/chip_name)"
# For gluur-peep: 503 power, 505 reset, 504 the light, where 1 is off.
for n in 503/23 505/27; do mkdir /lines/gpio${n%/*}; ln -s $S${n#*/}/value /lines/gpio${n%/*}/value; done
mkdir /lines/gpio504; echo 0 >/lines/gpio504/value
(while :; do case $(cat /lines/gpio504/value) in 1) p=pull-down;; *) p=pull-up;; esac; echo $p >${S}24/pull; sleep 0.05; done) &
is() { if [ "$2" = "$3" ]; then echo "ok    $1"; else echo "FAIL  $1: \"$2\", not \"$3\""; fi; }
# gluur-peep takes the high level for the press here, so it does not wait for it.
until_levels() { n=0; until [ "$(levels)" = "$1" ] || [ $n = 30 ]; do sleep 0.1; n=$((n + 1)); done; }
levels() { cat ${S}23/value ${S}27/value | tr '\n' ' '; }
server() { rm -rf state; ./gluur run --board raspberry-pi --video off --state /t/state --listen 127.0.0.1:8443 "$@" >server.txt 2>&1 & echo $! >server.pid
    n=0; until grep -q 'web: listening' server.txt || [ $n = 100 ]; do sleep 0.2; n=$((n + 1)); done; sleep 0.5; }
# Our processes; with a name only those of that role.
ours() { for d in /proc/[0-9]*; do case "$(tr '\0' ' ' 2>/dev/null <$d/cmdline)" in *"gluur r"*"$1"*) echo ${d#/proc/};; esac; done; }
stop() { kill -9 $(cat server.pid) 2>/dev/null; n=0; while [ -n "$(ours)" ] && [ $n -lt 50 ]; do sleep 0.2; n=$((n + 1)); done; [ $n -lt 50 ] || echo "FAIL  processes stay behind"; }
rest() { for p in 23 27; do echo pull-$1 >${S}$p/pull; done; }
says() { if grep -q "$1" server.txt; then echo "ok    it says: $1"; else echo "FAIL  it does not say: $1"; cat server.txt; fi; }
peep() { ./gluur-peep 127.0.0.1:8443 hands /lines $1; }
taken() { ./gluur-peep 127.0.0.1:8443 api GET /api/state >/dev/null && echo "ok    the server runs all the same" || echo "FAIL  no server"; }

echo "== start"
rest up
is "both levels are high before" "$(levels)" "1 1 "
server --power-button 23 --reset-button 27 --power-light 24
is "both buttons are up" "$(levels)" "0 0 "
grep 'start: \|input: ' server.txt
is "each role has its user" "$(for p in $(ours 'input '); do awk '/^Uid/ { print $2 } /^Seccomp:/ { print $2 }' /proc/$p/status; done | tr '\n' ' ')" "8103 2 "
peep state:on:power,reset
stop; rest down; server --power-button 23 --reset-button 27 --power-light 24; peep light
# This presses, and kills the input role during a press, stops it, and kills the starting process.
stop; server --power-button 23 --reset-button 27 --power-light 24; peep buttons
is "both buttons are up" "$(levels)" "0 0 "
stop
echo "== a low level presses"
rest up
server --power-button 23:low --reset-button 27:low
is "both buttons are up, so the levels are high" "$(levels)" "1 1 "
says 'GPIO 23 rests at a low level, so the power button may be down'
peep state:unknown:power,reset
stop; server --power-button 23:low --reset-button 27:low
peep hold >/dev/null; until_levels "0 1 "; is "the button is down, so its level is low" "$(levels)" "0 1 "
sleep 7; is "and up again" "$(levels)" "1 1 "
stop
echo "== the server ends during a press"
rest down
server --power-button 23 --reset-button 27; peep hold >/dev/null; is "the button is down" "$(levels)" "1 0 "
kill $(cat server.pid); sleep 1; is "and up" "$(levels)" "0 0 "; is "no process stays" "$(ours)" ""
echo "== only some are connected"
rest up
server --power-button 23; peep state:unknown:power; is "the other pin is not ours" "$(cat ${S}27/value)" 1; stop
server --power-light 24; peep state:on:; stop
echo "== all processes are killed at once during a press"
rest down
server --power-button 23 --reset-button 27; peep hold
kill -9 $(ours); sleep 1; is "the level is the one at rest, with this chip" "$(levels)" "0 0 "
rest up; server --power-button 23 --reset-button 27; is "the next start lets go" "$(levels)" "0 0 "; stop
echo "== what is refused, and the server still runs"
rest up
refused() { t=$1; shift; server "$@"; says "no power buttons: .*$t"; taken; is "nothing was changed" "$(levels)" "1 1 "; stop; }
refused 'GPIO 23 is given for the power button and for the reset button' --power-button 23 --reset-button 23
refused 'GPIO 28 for the power button is not on the header' --power-button 28
refused 'GPIO 5 for the reset button is in use by "a-fan"' --power-button 23 --reset-button 5
refused 'GPIO 23 for the power button does not exist' --power-button 23 --gpio-chip other
refused 'there is no GPIO chip nothing; found: .*other' --power-button 23 --gpio-chip nothing
refused 'nobody said where they are connected'
server --power-button 23 --listen 127.0.0.1:8444; mv server.pid first.pid; cp server.txt first.txt
./gluur run --board raspberry-pi --video off --state /t/state2 --listen 127.0.0.1:8445 --power-button 23 --reset-button 27 >server.txt 2>&1 & echo $! >server.pid; sleep 5
says 'GPIO 23 for the power button is in use by "gluur"'
kill -9 $(cat first.pid); stop
echo "== the next server starts while the last one is still ending, as after an update"
server --power-button 23; (sleep 2; kill -9 $(ours)) & sleep 0.5; mv server.txt first.txt
./gluur run --board raspberry-pi --video off --state /t/state2 --listen 127.0.0.1:8445 --power-button 23 >server.txt 2>&1 & sleep 1.2; is "it waits" "$(grep -c 'no power buttons\|listening' server.txt)" 0
echo "== end"
poweroff -f
INIT
chmod 755 "$W/disk/init"
(cd "$W/disk" && find . | cpio -o -H newc --quiet | gzip -1) >"$W/disk.gz"
export LD_LIBRARY_PATH=$M/usr/lib/x86_64-linux-gnu
fast=(); [ -w /dev/kvm ] && fast=(-enable-kvm -cpu host)
timeout "${LIMIT:-400}" "$M/usr/bin/qemu-system-x86_64" -L "$M/usr/share/qemu" -L "$M/usr/share/seabios" "${fast[@]}" -m 512 -smp 1 -nographic -no-reboot -nic none \
    -kernel "$D/root/vmlinuz" -initrd "$W/disk.gz" -append "console=ttyS0 quiet panic=-1" </dev/null | tr -d '\r' | tee out/gpio.txt
grep -q '^== end' out/gpio.txt && ! grep -q '^FAIL' out/gpio.txt
