#!/bin/bash
# Tests the tiny screen and its button in a small virtual machine on the build machine:
#   tools/test-screen.sh       after tools/build.sh
# Real there: our program, its users and filters, and the calls to the kernel. Simulated by `gluur-peep glass`: the display on its bus and
# the key; by the kernel: the pins of a Raspberry Pi. The kernel comes from tools/kernel.sh.
set -euo pipefail
cd "$(dirname "$0")/.."
. tools/env.sh
. tools/kernel.sh
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
mkdir -p "$W/disk"/{bin,dev,proc,sys,etc,m,t,glass,lines}
cp "$M/usr/bin/busybox" "$W/disk/bin/busybox"
cp out/x86_64/gluur out/x86_64/gluur-peep "$W/disk/t/"
cp "$D"/root/*.ko "$W/disk/m/"
cat >"$W/disk/init" <<'INIT'
#!/bin/busybox sh
/bin/busybox --install -s /bin
export PATH=/bin
mount -t proc proc /proc; mount -t sysfs sys /sys; mount -t devtmpfs dev /dev; mount -t configfs none /sys/kernel/config
ip link set lo up
hostname gluur
echo root:x:0:0::/:/bin/sh >/etc/passwd
for n in 1 2; do for f in /m/*.ko; do insmod $f 2>/dev/null; done; done
mkdir /disk; mount -t tmpfs none /disk
cd /t
G=/glass
is() { if [ "$2" = "$3" ]; then echo "ok    $1"; else echo "FAIL  $1: \"$2\", not \"$3\""; fi; }
says() { if grep -q "$1" $2; then echo "ok    it says: $1"; else echo "FAIL  it does not say: $1"; cat $2; fi; }
ours() { for d in /proc/[0-9]*; do case "$(tr '\0' ' ' 2>/dev/null <$d/cmdline)" in *gluur\ r*"$1"*|*gluur\ s*"$1"*) echo ${d#/proc/};; esac; done; }
server() { rm -rf /disk/state; ./gluur run --video off --state /disk/state --listen 127.0.0.1:8443 "$@" >server.txt 2>&1 & echo $! >server.pid
    n=0; until grep -q 'web: listening' server.txt || [ $n = 100 ]; do sleep 0.2; n=$((n + 1)); done; }
stop() { kill -9 $(cat server.pid) 2>/dev/null; n=0; while [ -n "$(ours)" ] && [ $n -lt 50 ]; do sleep 0.2; n=$((n + 1)); done; [ $n -lt 50 ] || echo "FAIL  processes stay behind"; }
key() { echo down >$G/key; sleep 0.05; echo up >$G/key; }
light() { head -n 1 $G/shown; }
until_is() { n=0; until [ "$(light)" = "$1" ] || [ $n = 100 ]; do sleep 0.1; n=$((n + 1)); done; is "the display is $1${2:+, $2}" "$(light)" "$1"; }
# Waits until it shows something else than before.
other() { n=0; while [ "$(cat $G/shown)" = "$1" ] && [ $n -lt 50 ]; do sleep 0.1; n=$((n + 1)); done; [ $n -lt 50 ] && echo "ok    $2" || echo "FAIL  not: $2"; }
works() { ./gluur-peep 127.0.0.1:8443 api GET /api/screen; }
setup() { rm -f gluur-peep.password; ./gluur-peep 127.0.0.1:8443 api GET /api/screen >/dev/null; }

echo "== no display"
server --board nanokvm-pcie
says 'screen: no display: /dev/i2c-5: No such file' server.txt; says 'screen: no button for the display: there is no input device' server.txt
works | grep '"works":false' >/dev/null && echo "ok    the page knows it" || echo "FAIL  the page does not know it"
stop
./gluur test-screen 1 --board nanokvm-pcie --state /disk/test >test.txt 2>&1; is "the test says so" "$?" 1; cat test.txt

echo "== the test for a person"
mkfifo $G/key
./gluur-peep glass i2c-5 0x3c $G & GLASS=$!; sleep 1; ls -l /dev/i2c-5
(sleep 1; key) &
(sleep 2; cp $G/shown first; sleep 3; cp $G/shown second) &
./gluur test-screen 3 --board nanokvm-pcie --state /disk/test >test.txt 2>&1; is "the test is content" "$?" 0; cat test.txt
says 'the button is pressed' test.txt; says 'the button is released' test.txt
cat first
sides() { is "all four sides are there: $1" "$(sed -n '2p;33p' $1 | sort -u) $(sed -n '2,33p' $1 | grep -c '^#.*#$')" "$(printf '#%.0s' $(seq 64)) 32"; }
sides first; is "the other half is dark, and not noise" "$(head -n 1 second) $(grep -c '#' second)" "on 0"
(sleep 1.5; cp $G/shown turned) &
./gluur test-screen 3 --board nanokvm-pcie --state /disk/test --screen-upside-down on >test.txt 2>&1; cat test.txt; sides turned
says 'F4 in large' test.txt; if [ "$(cat turned)" = "$(cat first)" ]; then echo "FAIL  it is not turned"; else echo "ok    it is turned"; fi; cat turned
is "the display is off" "$(light)" off
touch $G/gone; ./gluur test-screen 1 --board nanokvm-pcie --state /disk/test >test.txt 2>&1; is "without an answer it ends" "$?" 1; says 'the display does not answer' test.txt; rm $G/gone

echo "== the server"
server --board nanokvm-pcie --screen-minute 1000
until_is on; cat $G/shown
p=$(ours ' screen ')
is "it has its own user and a filter" "$(awk '/^Uid/ { print $2 } /^Seccomp:/ { print $2 }' /proc/$p/status | tr '\n' ' ')" "8106 2 "
is "it sees no files" "$(ls /proc/$p/root/ | wc -l)" 0
is "it has only its bus and its key open" "$(ls -l /proc/$p/fd | awk '/\/dev\// { print $NF }' | sort -u | tr '\n' ' ')" "/dev/i2c-5 /dev/input/$(basename $(ls -d /sys/class/input/*/device/name | while read f; do grep -qx gpio-keys $f && dirname $(dirname $f); done | grep event)) "
setup; before=$(cat $G/shown)
other "$before" "it is set up, so the setup page is gone"
for page in status eyes 'in use'; do before=$(cat $G/shown); key; other "$before" "the button goes on to: $page"; cat $G/shown; done
until_is off "after the time"
key; until_is on "after the button"
is "only this address was used" "$(sort -u $G/addresses)" 0x3c
stop; until_is off "at the end"

server --board nanokvm-pcie --screen-first-page 4; until_is on; is "a wrong setting shows nothing" "$(grep -c '#' $G/shown)" 0; stop

echo "== the display is there later"
touch $G/gone
server --board nanokvm-pcie; setup; sleep 1
says 'screen: no display answers' server.txt; works
rm $G/gone; key; until_is on; says 'screen: the display answers' server.txt; works; stop

echo "== the display hangs"
server --board nanokvm-pcie --versions /disk/versions; until_is on; setup; sleep 1
touch $G/hangs; key; sleep 0.5
p=$(ours ' screen '); kill -9 $p; sleep 0.3
is "nothing can end the role now, as with a driver that hangs" "$(awk '/^State/ { print $2 }' /proc/$p/status)" D
t=$(date +%s)
for n in 1 2 3; do works >/dev/null && echo "ok    the page answers" || echo "FAIL  the page does not answer"; done
is "at once" "$(($(date +%s) - t < 4))" 1
t=$(date +%s); kill $(cat server.pid); n=0; while kill -0 $(cat server.pid) 2>/dev/null && [ $n -lt 100 ]; do sleep 0.1; n=$((n + 1)); done
is "the server ends at once" "$(($(date +%s) - t < 4))" 1
rm $G/hangs; sleep 1; is "no process stays" "$(ours)" ""

echo "== a Raspberry Pi with a button on a pin"
C=/sys/kernel/config/gpio-sim/header; mkdir $C $C/pins; echo 54 >$C/pins/num_lines; echo pinctrl-bcm2711 >$C/pins/label; echo 1 >$C/live
P=$(ls -d /sys/devices/platform/$(cat $C/dev_name)/*/sim_gpio17)/pull; echo pull-up >$P
server --board raspberry-pi --screen ssd1306 --screen-size 64x32 --screen-bus /dev/i2c-5 --screen-button 17:low; until_is on; setup; sleep 1.5
before=$(cat $G/shown); echo pull-down >$P; sleep 0.1; other "$before" "a low level is a press"
before=$(cat $G/shown); echo pull-up >$P; sleep 0.5; is "the end of it is none" "$(cat $G/shown)" "$before"
grep 'screen: ' server.txt; stop
server --board raspberry-pi; is "without the option there is no role for it" "$(ours ' screen ')" ""; stop
echo "== PiKVM"
kill $GLASS; sleep 0.5; rm -f $G/shown $G/addresses; ./gluur-peep glass i2c-1 0x3c $G & sleep 1
printf 'Raspberry Pi 4 Model B Rev 1.4\0' >model
server --board pikvm-v3 --model-file /t/model; until_is on; setup; cat $G/shown
is "USB is connected" "$(cat $(dirname $P | sed 's/17$/5/')/value)" 1
works | grep '"button":false' >/dev/null && echo "ok    the page knows that there is no button" || echo "FAIL  the page thinks that there is a button"
is "no other part of the bus was used" "$(sort -u $G/addresses)" 0x3c
stop; until_is off "at the end"
echo "== what the roles may do"
./gluur test-roles --board nanokvm-pcie --state /disk/roles --only devices | grep 'i2c\|FAIL\|result'
echo "== end"
poweroff -f
INIT
chmod 755 "$W/disk/init" tools/test-screen.sh
(cd "$W/disk" && find . | cpio -o -H newc --quiet | gzip -1) >"$W/disk.gz"
export LD_LIBRARY_PATH=$M/usr/lib/x86_64-linux-gnu
fast=(); [ -w /dev/kvm ] && fast=(-enable-kvm -cpu host)
timeout "${LIMIT:-300}" "$M/usr/bin/qemu-system-x86_64" -L "$M/usr/share/qemu" -L "$M/usr/share/seabios" "${fast[@]}" -m 512 -smp 1 -nographic -no-reboot -nic none \
    -kernel "$D/root/vmlinuz" -initrd "$W/disk.gz" -append "console=ttyS0 quiet panic=-1" </dev/null | tr -d '\r' | tee out/screen.txt
grep -q '^== end' out/screen.txt && ! grep -q '^FAIL' out/screen.txt
