#!/bin/bash
# Tests the USB device, the virtual drive and the power buttons in a small virtual machine on the build machine:
#   tools/test-hands.sh       after tools/build.sh
# Real there: the kernel's gadget framework, configfs, the lines in sysfs, our program for the card and all its users. Simulated: the USB
# controller (dummy_hcd), so the machine is plugged into itself; the lines lead nowhere; and the power light is a line that we set.
# The kernel is a newer one than on the card.
set -euo pipefail
cd "$(dirname "$0")/.."
. tools/env.sh
M=$NK/machine/root
B=$NK/machine/riscv64/root
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
mkdir -p "$W/disk"/{bin,dev,proc,sys,etc,m,t,lines}
cp "$B/usr/bin/busybox" "$W/disk/bin/busybox"
cp out/riscv64/gluur out/riscv64/gluur-peep tools/card-hands.sh "$W/disk/t/"
K=$(echo "$B"/usr/lib/modules/*)
for m in libcomposite usb_f_hid usb_f_mass_storage udc-core dummy_hcd usbcore usb-common configfs hid hid-generic usbhid evdev \
    scsi_mod scsi_common sd_mod sr_mod cdrom usb-storage crc-t10dif crct10dif_common t10-pi crc64-rocksoft crc64 crc64-rocksoft_generic; do
    f=$(find "$K" -name "$m.ko.xz")
    [ -z "$f" ] || xz -dc "$f" >"$W/disk/m/$m.ko"
done
cat >"$W/disk/init" <<'INIT'
#!/bin/busybox sh
/bin/busybox --install -s /bin
export PATH=/bin
mount -t proc proc /proc; mount -t sysfs sys /sys; mount -t devtmpfs dev /dev
ip link set lo up
echo root:x:0:0::/:/bin/sh >/etc/passwd
# In any order, until all have what they need.
for n in 1 2 3 4 5; do for f in /m/*.ko; do insmod $f 2>/dev/null; done; done
mount -t configfs none /sys/kernel/config
cd /t
base=$(cat /sys/class/gpio/gpiochip*/base | head -n 1)
# Our names for the lines of this machine. The light is an input for the server, and an output for us.
i=3
for n in 503 504 505; do
    l=$((base + i)); i=$((i + 1))
    echo $l >/sys/class/gpio/export; echo out >/sys/class/gpio/gpio$l/direction
    mkdir /lines/gpio$n; ln -s /sys/class/gpio/gpio$l/value /lines/gpio$n/value; ln -s /sys/class/gpio/gpio$l/direction /lines/gpio$n/direction
done
rm /lines/gpio504/direction; echo in >/lines/gpio504/direction
levels() { cat /lines/gpio503/value /lines/gpio505/value | tr '\n' ' '; }
down() { echo 1 >/lines/gpio503/value; echo 1 >/lines/gpio505/value; }
server() { ./gluur run --board nanokvm-pcie --buttons-at /lines --state /t/state --listen 127.0.0.1:8443 "$@" >server.txt 2>&1 & echo $! >server.pid; }
ready() { n=0; until grep -q "$1" server.txt || [ $n = 90 ]; do sleep 1; n=$((n + 1)); done; }
stop() { kill $(cat server.pid); sleep 3; }
is() { if [ "$2" = "$3" ]; then echo "ok    $1"; else echo "FAIL  $1: $2"; fi; }
says() { if grep -q "$1" server.txt; then echo "ok    it says: $1"; else echo "FAIL  it does not say: $1"; cat server.txt; fi; }
gadget() { ls /sys/kernel/config/usb_gadget; }

echo "== a device on which the lines mean something else"
down; echo alpha >/lines/hw; server; ready 'web: listening'; sleep 3
is "the lines stay as they are" "$(levels)" "1 1 "
says 'no power buttons: the device says it is "alpha"'
echo "== without numbers there is no USB device"
says 'usb-id is missing'
is "no device" "$(gadget)" ""
stop
echo "== a board without power control, although the lines are there"
down; echo beta >/lines/hw; ./gluur run --board nanokvm-lite --buttons-at /lines --state /t/lite --listen 127.0.0.1:8443 >server.txt 2>&1 & echo $! >server.pid; ready 'web: listening'; sleep 3
is "the lines stay as they are" "$(levels)" "1 1 "
is "no process has opened one" "$(ls -l /proc/[0-9]*/fd 2>/dev/null | grep -c 'gpio\|i2c')" 0
is "no process for a display" "$(cat /proc/[0-9]*/cmdline 2>/dev/null | tr '\0' ' ' | grep -c 'role [s]creen')" 0
is "it does not speak of them" "$(grep -c 'button\|display' server.txt)" 0
stop
echo "== a line that is not set up"
echo pcie >/lines/hw; mv /lines/gpio505 /lines/away; server; ready 'web: listening'; sleep 3
is "the other one stays as it is" "$(cat /lines/gpio503/value)" 1
says 'line 505 is not set up'
stop; mv /lines/away /lines/gpio505
echo "== another program has the USB port"
G=/sys/kernel/config/usb_gadget/other
mkdir -p $G/configs/c.1 $G/functions/mass_storage.0; ln -s $G/functions/mass_storage.0 $G/configs/c.1/; ls /sys/class/udc >$G/UDC
server --usb-id 1d6b:0104; ready 'web: listening'; sleep 2
says 'another program uses the USB port'
is "only the other device" "$(gadget)" other
stop; echo >$G/UDC
echo "== it is not connected any more, but keeps its keyboard and mice"
for i in 0 1 2; do mkdir $G/functions/hid.$i; done
server --usb-id 1d6b:0104; ready 'web: listening'; sleep 2
says 'keep 3 of the 4 keyboards and mice'
is "nothing of ours is left" "$(gadget)" other
if mkdir $G/functions/hid.3 && ! mkdir $G/functions/hid.4 2>/dev/null; then echo "ok    the kernel allows 4"; else echo "FAIL  the kernel does not allow 4"; fi
stop; rmdir $G/functions/hid.*; rm $G/configs/c.1/mass_storage.0; rmdir $G/configs/c.1 $G/functions/mass_storage.0 $G

echo "== everything"
# These numbers are for this machine only.
down; rm -rf state; server --usb-id 1d6b:0104; ready 'web: listening'; sleep 3
is "both buttons are up after the start" "$(levels)" "0 0 "
./gluur-peep 127.0.0.1:8443 hands /lines all 1d6b:0104 || cat server.txt
grep -v 'video\|encoder' server.txt | tail -n 40
ls -ln state state/web/images
echo "== the server starts again while an image is in the drive"
L=/sys/kernel/config/usb_gadget/gluur/functions/mass_storage.drive/lun.1
is "the image is still there" "$(sed "s|.*/||" $L/file)" b.img
before=$(ls -d /sys/bus/usb/devices/*-1; cat /sys/bus/usb/devices/1-1/devnum)
down; server --usb-id 1d6b:0104; ready 'web: listening'; sleep 5
says 'the USB device is there already'
is "both buttons are up" "$(levels)" "0 0 "
is "the image is still there" "$(sed "s|.*/||" $L/file)" b.img
is "the computer noticed nothing" "$(ls -d /sys/bus/usb/devices/*-1; cat /sys/bus/usb/devices/1-1/devnum)" "$before"
stop
echo "== other numbers make another device"
server --usb-id 1d6b:0105; ready 'made the USB device'; sleep 2
is "the new number" "$(cat /sys/kernel/config/usb_gadget/gluur/idProduct)" 0x0105
is "the computer sees it" "$(cat /sys/bus/usb/devices/1-1/idProduct)" 0105
cat /sys/bus/usb/devices/1-1/serial state/usb-serial; echo
echo "== writes without the server, with the cable out and in"
stop
(sleep 2; echo 0 >/sys/bus/usb/devices/1-1/authorized; sleep 2; echo 1 >/sys/bus/usb/devices/1-1/authorized) &
./gluur-peep writes 8
echo "== a computer that is in use"
rm -rf state; server --usb-id 1209:0001 --key-pace 2 --video off; ready 'web: listening'; sleep 3
is "no video role" "$(cat /proc/[0-9]*/cmdline 2>/dev/null | tr '\0' ' ' | grep -c 'role [v]ideo')" 0
is "nor was there one" "$(grep -c 'video role\|^video:' server.txt)" 0
is "the others are there" "$(cat /proc/[0-9]*/cmdline 2>/dev/null | tr '\0' ' ' | grep -o 'role [wid][a-z]*' | sort -u | wc -l)" 3
./gluur-peep look 1209:0001
./gluur-peep 127.0.0.1:8443 attached 1209:0002 >a.txt; is "other numbers are refused" "$(grep -c 'Nothing was typed' a.txt)" 1
./gluur-peep 127.0.0.1:8443 attached 1209:0001 keys,letters,drive >a.txt 2>&1 & p=$!
n=0; until grep -q 'are ours' a.txt || [ $n = 60 ]; do sleep 1; n=$((n + 1)); done
for e in $(sed -n 's/^ok *\(event.*\) are ours.*/\1/p' a.txt | head -n 1 | tr -d ,); do cat /dev/input/$e >heard.$e 2>/dev/null & done
sleep 1; is "another program listens to three" "$(ls heard.* | wc -l)" 3
./gluur-peep 127.0.0.1:8443 attached 1209:0001 >b.txt; is "when another program has them, nothing is typed" "$(grep -c 'cannot be taken.*Nothing was typed' b.txt)" 1
wait $p; cat a.txt; is "it says so" "$(grep -c '^result: PASS' a.txt)" 1
is "the other program heard nothing" "$(cat heard.* | wc -c)" 0
stop
echo "== the steps for the card"
export USB_ID=1d6b:0104 LINES_AT=/lines KIND_AT=/lines/hw
sh card-hands.sh buttons >/dev/null
is "without the owner's yes no button was touched" "$(grep -c BUTTONS=free hands-steps.txt)" 1
unset BUTTONS
sh card-hands.sh image >/dev/null; is "a card in a computer gets no USB device" "$(grep -c 'no USB device on' hands-steps.txt)" 1
export USB_ON_CARD=free
down; sh card-hands.sh image; is "without the owner's yes the lines stay as they are" "$(levels)" "1 1 "
sh card-hands.sh letters 2 >/dev/null; is "no Enter without a text field" "$(grep -c 'TEXT_FIELD=open' hands-steps.txt)" 1
export BUTTONS=free SECONDS_LONG=5 TEXT_FIELD=open
# It shows that a program hears the keys when nobody has taken them.
# Again and again, because each step makes a new device.
for e in 0 1 2; do while [ ! -e enough ]; do cat /dev/input/event$e >>heard.all 2>/dev/null; sleep 0.2; done & done
for s in look buttons killed image writes serve 'letters 2' end; do sh card-hands.sh $s 2>&1 | sed 's/^== /-- /' ; done
is "nothing is left" "$(gadget)" ""
touch enough
if [ "$(cat heard.all | wc -c)" -gt 1000 ]; then echo "ok    a program hears what nobody has taken"; else echo "FAIL  nothing heard"; fi
is "both buttons are up" "$(levels)" "0 0 "
echo "== end"
reboot -f
INIT
chmod 755 "$W/disk/init"
(cd "$W/disk" && find . | cpio -o -H newc --quiet | gzip -1) >"$W/disk.gz"
export LD_LIBRARY_PATH=$M/usr/lib/x86_64-linux-gnu
timeout "${LIMIT:-590}" "$M/usr/bin/qemu-system-riscv64" -machine sifive_u -bios "$M/usr/lib/riscv64-linux-gnu/opensbi/generic/fw_dynamic.bin" \
    -m 1024 -smp 2 -nographic -no-reboot -kernel "$(ls "$B"/boot/vmlinu[xz]-* | tail -1)" -initrd "$W/disk.gz" \
    -append "console=ttySIF0 quiet panic=-1" </dev/null | tr -d '\r' | sed '/^== end/q' | tee out/hands.txt
grep -q '^== end' out/hands.txt && ! grep -q '^FAIL' out/hands.txt
