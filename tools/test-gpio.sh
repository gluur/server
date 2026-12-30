#!/bin/bash
# Tests the buttons on the pins of a Raspberry Pi, and those of the ATX board of a JetKVM, each in a small virtual machine on the build machine:
#   tools/test-gpio.sh       after tools/build.sh
# Real there: our program, its users and filters, and the GPIO interface of the kernel. Simulated by the kernel (gpio-sim): the chip.
# The ATX board is simulated by gluur-peep, at the end of a pseudo terminal.
# The kernel comes from tools/kernel.sh.
set -euo pipefail
cd "$(dirname "$0")/.."
. tools/env.sh
. tools/kernel.sh
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
mkdir -p "$W/disk"/{bin,dev,proc,sys,etc,m,t,lines}
cp "$M/usr/bin/busybox" "$W/disk/bin/busybox"
cp out/x86_64/gluur out/x86_64/gluur-peep "$W/disk/t/"
cp "$D"/root/{gpio-sim,dev-sync-probe}.ko "$W/disk/m/"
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
# For gluur-peep, with the numbers of a NanoKVM: 23 power, 25 reset, 24 the light, where 1 is off.
for n in 23/23 25/27; do mkdir /lines/gpio${n%/*}; ln -s $S${n#*/}/value /lines/gpio${n%/*}/value; done
mkdir /lines/gpio24; echo 0 >/lines/gpio24/value
(while :; do case $(cat /lines/gpio24/value) in 1) p=pull-down;; *) p=pull-up;; esac; echo $p >${S}24/pull; sleep 0.05; done) &
is() { if [ "$2" = "$3" ]; then echo "ok    $1"; else echo "FAIL  $1: \"$2\", not \"$3\""; fi; }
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

# tools/arm/vm-arm.sh takes this block and the functions above from this file, for the test on ARM. Tell it about new names.
if grep -q part=jetkvm /proc/cmdline; then
echo "== JetKVM with the ATX board"
mkdir -p /dev/pts /atx; mount -t devpts devpts /dev/pts 2>/dev/null
./gluur-peep atx /atx >atx.txt 2>&1 & atx=$!
n=0; until [ -e /atx/line ] || [ $n = 50 ]; do sleep 0.1; n=$((n + 1)); done; cat atx.txt
jet() { rm -rf state; ./gluur run --board jetkvm --video off --state /t/state --listen 127.0.0.1:8443 --serial-line /atx/line "$@" >server.txt 2>&1 & echo $! >server.pid
    n=0; until grep -q 'web: listening' server.txt || [ $n = 100 ]; do sleep 0.2; n=$((n + 1)); done; sleep 1.5; }
both() { echo "$(cat /atx/gpio23/value | head -c 1) $(cat /atx/gpio25/value | head -c 1)"; }
press() { ./gluur-peep 127.0.0.1:8443 hands /atx $1; }
printf 'BTN_PWR_ON\n' >/atx/line; sleep 0.2; is "the power button is down before" "$(both)" "1 0"
jet; says 'nobody said that the ATX board is connected'; taken; is "nothing was sent" "$(both)" "1 0"; stop
jet --atx-board on; is "both buttons are up" "$(both)" "0 0"
is "the input role has its user and filter" "$(for p in $(ours 'input '); do awk '/^Uid/ { print $2 } /^Seccomp:/ { print $2 }' /proc/$p/status; done | tr '\n' ' ')" "8103 2 "
press state:on:power,reset; stop; jet --atx-board on; press light; stop
jet --atx-board on; press buttons; is "both buttons are up" "$(both)" "0 0"; stop
jet --atx-board on; press hold >/dev/null; is "the button is down" "$(both)" "1 0"; kill $(cat server.pid); sleep 1; is "the server ends, and it is up" "$(both)" "0 0"; stop
# `kill` ends one after the other, and whoever sees that would let go of the button. So all of them stop first.
jet --atx-board on; press hold >/dev/null; kill -STOP $(cat server.pid) $(ours); kill -9 $(ours); sleep 1; is "all are killed at once: it stays down, as the notes say" "$(both)" "1 0"
jet --atx-board on; is "the next start lets go" "$(both)" "0 0"
touch /atx/gone; sleep 5; press state:unknown:power,reset; stop; rm /atx/gone; sleep 2
touch /atx/gone; jet --atx-board on; says 'no power buttons: .*no ATX board answers'; taken; stop; kill $atx
echo "== end"; poweroff -f; sleep 60
fi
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
peep hold:low >/dev/null; is "the button is down, so its level is low" "$(levels)" "0 1 "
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
echo "== PiKVM"
all() { for n in "$@"; do cat $S$n/value; done | tr '\n' ' '; }
board() { n=$1; shift; rm -rf state; ./gluur run --board $n --video off --state /t/state --listen 127.0.0.1:8443 --model-file /t/model "$@" >server.txt 2>&1 & echo $! >server.pid
    n=0; until grep -q 'web: listening' server.txt || [ $n = 100 ]; do sleep 0.2; n=$((n + 1)); done; sleep 0.5; }
kill $(jobs -p) 2>/dev/null; rest up; for n in 4 6 12 13 22 24; do echo pull-up >$S$n/pull; done; echo pull-down >${S}22/pull
printf 'Raspberry Pi Compute Module 4 Rev 1.1\0' >model
board pikvm-v4-plus
is "both buttons are up, USB is connected, and line 6 is low" "$(all 23 27 22 6)" "0 0 1 0 "
is "the light of the V3 and both fans are not touched" "$(all 24 12 13)" "1 1 1 "
says 'nothing controls the fan.*gpio=13=op,dh'; echo pull-up >${S}4/pull; sleep 1; peep state:on:power,reset
says 'gets no keyboard, mouse and drive: the USB port is not ready.*dtoverlay=dwc2,dr_mode=peripheral'
echo pull-down >${S}4/pull; sleep 0.5; kill -9 $(ours 'input '); sleep 2.5; is "USB stays connected without a role" "$(all 22)" "1 "
stop
printf 'Raspberry Pi 4 Model B Rev 1.4\0' >model
board pikvm-v4-mini; says 'no power buttons: pikvm-v4-mini is for a Raspberry Pi Compute Module 4, and this is "Raspberry Pi 4 Model B Rev 1.4"'
is "nothing was changed" "$(all 23 27 22 6)" "1 1 0 1 "; taken; stop
rm model; board pikvm-v3; says 'not known which Raspberry Pi this is'; is "nothing was changed" "$(all 23 27)" "1 1 "; stop
printf 'Raspberry Pi 4 Model B Rev 1.4\0' >model; board pikvm-v3; says 'GPIO 5 for the USB connection to the computer is in use by "a-fan"'
is "the buttons work all the same" "$(all 23 27)" "0 0 "; stop
printf 'Raspberry Pi Compute Module 4 Rev 1.1\0' >model
board raspberry-pi; says 'If it is in a PiKVM V4, use --board pikvm-v4-mini or pikvm-v4-plus'; is "nothing was changed" "$(all 23 27 22 6)" "1 1 0 1 "; stop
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
machine() { timeout "${LIMIT:-400}" "$M/usr/bin/qemu-system-x86_64" -L "$M/usr/share/qemu" -L "$M/usr/share/seabios" "${fast[@]}" -m 512 -smp 1 -nographic -no-reboot -nic none \
    -kernel "$D/root/vmlinuz" -initrd "$W/disk.gz" -append "console=ttyS0 quiet panic=-1 part=$1" </dev/null | tr -d '\r' >"out/gpio-$1.txt"; }
# Side by side. PARTS=jetkvm runs only that one.
for p in ${PARTS:-pins jetkvm}; do machine $p & done; wait
bad=0
for p in ${PARTS:-pins jetkvm}; do
    cat "out/gpio-$p.txt"
    grep -q '^== end' "out/gpio-$p.txt" && ! grep -q '^FAIL' "out/gpio-$p.txt" || bad=1
done
exit $bad
