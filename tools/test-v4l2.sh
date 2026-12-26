#!/bin/bash
# Tests the board `raspberry-pi` in a small virtual machine on the build machine, as far as that works without a Raspberry Pi:
#   tools/test-v4l2.sh       after tools/build.sh
# Real there: the video devices of the kernel, our program for the card and all its users. Simulated: the computer and the HDMI input, by
# the kernel's own test driver `vivid`. There is no encoder of a chip, so the processor encodes; the machine is slow, so few pictures.
set -euo pipefail
cd "$(dirname "$0")/.."
. tools/env.sh
M=$NK/machine/root
B=$NK/machine/riscv64/root
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
mkdir -p "$W/disk"/{bin,dev,proc,sys,etc,m,t}
cp "$B/usr/bin/busybox" "$W/disk/bin/busybox"
cp out/riscv64/gluur out/riscv64/gluur-peep "$W/disk/t/"
K=$(echo "$B"/usr/lib/modules/*)
for m in mc videodev v4l2-dv-timings v4l2-tpg videobuf2-common videobuf2-v4l2 videobuf2-memops videobuf2-vmalloc videobuf2-dma-contig cec \
    rc-core fb sysimgblt sysfillrect syscopyarea fb_sys_fops sys_fillrect sys_imageblit sys_copyarea cfbfillrect cfbcopyarea cfbimgblt vivid; do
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
# The first one is a HAT with an HDMI input, the second one a camera.
for n in 1 2 3 4 5; do for f in /m/*.ko; do
    case $f in *vivid*) insmod $f n_devs=2 node_types=1,1 num_inputs=1,1 input_types=3,0 2>/tmp.txt;; *) insmod $f 2>/dev/null;; esac
done; done
cd /t
echo "== devices"; ls /dev/video*; cat /sys/class/video4linux/*/name; [ -e /dev/video1 ] || cat /tmp.txt
rate="--fps ${FPS:-2} --complete-every 5"
echo "== the HDMI input is found"
./gluur test-video 20 --board raspberry-pi --state /t/hdmi $rate 2>&1
echo "== a camera only when somebody names it"
./gluur test-video 20 --board raspberry-pi --state /t/stick --video-input /dev/video1 --fps 1 --complete-every 5 2>&1
echo "== what the video role cannot do"
./gluur test-roles --board raspberry-pi --state /t/roles 2>&1 | grep 'video\|result\|FAIL'
echo "== the whole server"
./gluur run --board raspberry-pi --state /t/state --listen 127.0.0.1:8443 $rate >server.txt 2>&1 & p=$!
n=0; until grep -q 'web: listening' server.txt || [ $n = 60 ]; do sleep 1; n=$((n + 1)); done
sleep 5; cat server.txt; kill $p; sleep 3
echo "== end"
reboot -f
INIT
chmod 755 "$W/disk/init"
(cd "$W/disk" && find . | cpio -o -H newc --quiet | gzip -1) >"$W/disk.gz"
export LD_LIBRARY_PATH=$M/usr/lib/x86_64-linux-gnu
timeout "${LIMIT:-500}" "$M/usr/bin/qemu-system-riscv64" -machine virt -bios "$M/usr/lib/riscv64-linux-gnu/opensbi/generic/fw_dynamic.bin" \
    -m 1024 -smp 2 -nographic -no-reboot -nic none -kernel "$(ls "$B"/boot/vmlinu[xz]-* | tail -1)" -initrd "$W/disk.gz" \
    -append "console=ttyS0 quiet panic=-1" </dev/null | tr -d '\r' | sed -n '1,/^== end/p' | tee out/v4l2.txt
grep -q '^== end' out/v4l2.txt && ! grep -q 'FAIL' out/v4l2.txt
