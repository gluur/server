#!/bin/bash
# vm-arm.sh roles|server|video|parts|drive|update|atx|glass: tests the server in a small virtual machine with 32-bit ARM, on the build machine.
# roles: what every role cannot do. server: the simulated board with a browser client. video: V4L2 with the kernel's test driver `vivid`.
# parts: an HDMI input in several parts, with the test driver `soc/rv1106/tests/vm/parts` of `gluur/gluur` (only with KERNEL; PARTS=<folder with the driver>).
# drive: the virtual drive. update: signed updates, a broken one, and a power cut (needs `gluur-test`, built with the feature `test-keys`).
# atx: `--board jetkvm` with a simulated ATX board; the steps are those of `tools/test-gpio.sh`.
# glass: the touch screen with colours, with the kernel's framebuffer for tests `vfb`, a folder for the backlight and a touch panel of uinput (only with KERNEL).
# Other programs: T=<folder>. Our own kernel in place of Debian's: KERNEL=<build folder>, which is `out` of `VARIANT=vm soc/build.sh rv1106 all` in `gluur/gluur`.
set -euo pipefail
S=$(cd "$(dirname "$0")/../.." && pwd)
. "$S/tools/arm/env.sh"
J=${J:-$NK/jetkvm}
T=${T:-$J/target/$ARM/debug}
KERNEL=${KERNEL:-}
R=$J/vm-arm/root
MODE=$1
TAG=${KERNEL:+-own}
mkdir -p "$J/logs"
W=$(mktemp -d "$J/vm.XXXXXX")
trap 'rm -rf "$W"' EXIT
mkdir -p "$W/disk"/{bin,dev,proc,sys,etc,tmp,m,t}
cp "$R/usr/bin/busybox" "$W/disk/bin/"
cp -L "$R"/usr/lib/ld-linux-armhf.so.3 "$W/disk/" 2>/dev/null || true
cp "$T/gluur" "$T/gluur-peep" "$W/disk/t/"
cp "$S/tools/card-live.sh" "$W/disk/t/"
if [ "$MODE" = atx ]; then
    G=$S/tools/test-gpio.sh
    { grep -E '^(is|ours|stop|says|taken)\(\) ' "$G"; sed -n '/^if grep -q part=jetkvm/,/^fi$/p' "$G" | sed '1d;$d'; } >"$W/disk/t/atx.sh"
    [ "$(wc -l <"$W/disk/t/atx.sh")" -gt 20 ] || { echo "the steps were not found in $G"; exit 1; }
fi
if [ "$MODE" = update ]; then
    cp "$J/out/gluur-test" "$W/disk/t/"
    # A key for this test only.
    K=$J/out/gluur-sign
    "$K" test-key "$W/key"
    "$K" public "$W/key.pub" >"$W/disk/t/update.pub"
    printf '#!/bin/sh\nexit 1\n' >"$W/broken"
    "$K" test-pack "$W/key" 9.0.1 sim "$W/disk/t/good.update" "$J/out/gluur-test"
    "$K" test-pack "$W/key" 9.0.2 sim "$W/disk/t/broken.update" "$W/broken"
fi
if [ "$MODE" = video ] || [ "$MODE" = parts ]; then
    K=${KERNEL:-$(echo "$R"/usr/lib/modules/*)}
    for m in mc videodev v4l2-dv-timings v4l2-tpg videobuf2-common videobuf2-v4l2 videobuf2-memops videobuf2-vmalloc videobuf2-dma-contig \
        cec rc-core font fb sysimgblt sysfillrect syscopyarea fb_sys_fops cfbfillrect cfbcopyarea cfbimgblt vivid; do
        f=$(find "$K" -name "$m.ko.xz" -o -name "$m.ko")
        case $f in "") ;; *.xz) xz -dc "$f" >"$W/disk/m/$m.ko" ;; *) cp "$f" "$W/disk/m/" ;; esac
    done
fi
[ "$MODE" != glass ] || cp "$KERNEL/drivers/video/fbdev/vfb.ko" "$W/disk/m/"
[ "$MODE" != parts ] || cp "${PARTS:-$KERNEL/../vm/parts}/gluur-parts.ko" "$W/disk/t/"
cat >"$W/disk/init" <<'I'
#!/bin/busybox sh
/bin/busybox --install -s /bin
export PATH=/bin
mount -t proc proc /proc; mount -t sysfs sys /sys; mount -t devtmpfs dev /dev
ip link set lo up
echo root:x:0:0::/:/bin/sh >/etc/passwd
echo secret >/etc/shadow; chmod 600 /etc/shadow
cd /t; uname -rm
mode=$(sed 's/.*mode=//; s/ .*//' /proc/cmdline)
case $mode in
roles)
    for d in cvi-base cvi-sys cvi-vi cvi-vpss cvi-mipi-rx cvi_vc_enc0 nk-srtp; do mknod -m 600 /dev/$d c 1 3; done
    ./gluur test-roles --board nanokvm-pcie --state /t/state 2>&1;;
server)
    ./gluur run --board sim --state /t/state --listen 127.0.0.1:8443 >server.txt 2>&1 & p=$!
    n=0; until grep -q 'web: listening' server.txt || [ $n = 60 ]; do sleep 1; n=$((n + 1)); done
    # On ARM with 32 bits, a wrong mark in the program would make all memory that can be read also run.
    for q in $(pidof gluur); do
        [ $((0x$(cat /proc/$q/personality) & 0x400000)) = 0 ] && ! grep -q ' .w.x\|wx' /proc/$q/maps && echo "ok    memory of process $q" || { echo "FAIL  memory of process $q"; cat /proc/$q/personality; grep x /proc/$q/maps; }
    done
    ./gluur-peep 127.0.0.1:8443 20 4 2>&1
    kill $p; sleep 2; cat server.txt;;
atx) . ./atx.sh;;
glass)
    is() { if [ "$2" = "$3" ]; then echo "ok    $1"; else echo "FAIL  $1: \"$2\", not \"$3\""; fi; }
    L=/sys/class/backlight; mount -t tmpfs none $L; mkdir $L/backlight; echo 255 >$L/backlight/max_brightness; echo 0 >$L/backlight/brightness
    light() { n=0; until [ "$(head -n 1 $L/backlight/brightness)" = "$1" ] || [ $n = 300 ]; do sleep 0.1; n=$((n + 1)); done; is "the light is $1${2:+, $2}" "$(head -n 1 $L/backlight/brightness)" "$1"; }
    sum() { md5sum </dev/fb0; }
    # Waits until it shows something else than before, and then until that stays.
    other() { n=0; while [ "$(sum)" = "$1" ] && [ $n -lt 100 ]; do sleep 0.1; n=$((n + 1)); done; [ $n -lt 100 ] && echo "ok    $2" || echo "FAIL  not: $2"; sleep 0.5; }
    A=127.0.0.1:8443
    for h in 300 240; do
        echo "== 240x$h"
        insmod /m/vfb.ko vfb_enable=1 mode_option=240x${h}M-16; echo 240,$h >/sys/class/graphics/fb0/virtual_size
        cat /sys/class/graphics/fb0/virtual_size /sys/class/graphics/fb0/bits_per_pixel /sys/class/graphics/fb0/stride
        rm -f finger; mkfifo finger; ./gluur-peep touch 240 $h finger & t=$!; sleep 1
        # At this place of the glass, turned as on the devices.
        (sleep 3; echo "30 40" >finger; sleep 1; echo up >finger) &
        ./gluur test-screen 6 --board jetkvm --state /t/try >test.txt 2>&1; is "the test is content" $? 0; cat test.txt
        [ $h = 300 ] && place='a finger at 40, 209' || place='a finger at 209, 199'
        grep -q "$place" test.txt && echo "ok    $place" || echo "FAIL  not: $place"
        light 0 "after the test"
        rm -rf state; ./gluur run --board jetkvm --video off --state state --screen-minute 6000 --listen $A >server.txt 2>&1 & p=$!
        n=0; until grep -q 'web: listening' server.txt || [ $n = 100 ]; do sleep 0.5; n=$((n + 1)); done
        light 80 "at the start"; before=$(sum)
        rm -f gluur-peep.password; ./gluur-peep $A api GET /api/screen; other "$before" "the setup page is gone"; before=$(sum)
        echo "== picture $h"; gzip -9 </dev/fb0 | base64; echo "== end of the picture"
        q=$(for d in /proc/[0-9]*; do case "$(tr '\0' ' ' 2>/dev/null <$d/cmdline)" in *gluur*' screen '*) echo ${d#/proc/};; esac; done)
        is "it has its own user and a filter" "$(awk '/^Uid/ { print $2 } /^Seccomp:/ { print $2 }' /proc/$q/status | tr '\n' ' ')" "8106 2 "
        is "it sees no files" "$(ls /proc/$q/root/ | wc -l)" 0
        echo "10 10" >finger; echo up >finger; other "$before" "a tap goes on"
        light 16 "after a while"; light 0 "after the time"
        echo "10 10" >finger; echo up >finger; light 80 "after a touch"
        kill $p; wait $p; light 0 "at the end"; cat server.txt
        kill $t; wait $t 2>/dev/null; rmmod vfb
    done;;
drive)
    ./gluur run --board sim --state drive --images /t/images --listen "[::]:8445" >drive.txt 2>&1 & p=$!
    n=0; until grep -q 'web: listening' drive.txt || [ $n = 60 ]; do sleep 1; n=$((n + 1)); done
    ./gluur-peep 127.0.0.1:8445 drive 2>&1
    kill $p; sleep 1; cat drive.txt;;
update)
    A=127.0.0.1:8446
    begin() { ./gluur-test run --board sim --state up --versions /t/versions --update-key "$(cat update.pub)" --trial-time 60 --listen $A >>up.txt 2>&1 & p=$!; }
    says() { n=0; until [ "$(grep -c "$2" up.txt)" -ge "$1" ] || [ $n = 60 ]; do sleep 1; n=$((n + 1)); done; [ $n -lt 60 ] && echo "ok    $1 times: $2" || echo "FAIL  not $1 times: $2"; }
    : >up.txt; begin; says 1 'web: listening'
    ./gluur-peep $A update good.update 2>&1
    says 2 'web: listening'; ./gluur-peep $A visit 9.0.1 2>&1; says 1 'version 9.0.1 works and stays'
    ./gluur-peep $A update broken.update 2>&1
    says 3 'web: listening'; ./gluur-peep $A visit 9.0.1 2>&1
    kill $p; sleep 1; cat up.txt;;
video)
    for n in 1 2 3 4 5; do for f in /m/*.ko; do
        case $f in *vivid*) insmod $f n_devs=2 node_types=1,1 num_inputs=1,1 input_types=3,0 2>/tmp.txt;; *) insmod $f 2>/dev/null;; esac
    done; done
    ls /dev/video*; cat /sys/class/video4linux/*/name; [ -e /dev/video1 ] || cat /tmp.txt
    echo "== HDMI input"
    ./gluur test-video 15 --board raspberry-pi --state /t/hdmi --fps 2 --complete-every 5 2>&1
    echo "== camera"
    ./gluur test-video 15 --board raspberry-pi --state /t/stick --video-input /dev/video1 --fps 1 --complete-every 5 2>&1;;
parts)
    for n in 1 2 3 4 5; do for f in /m/*.ko; do case $f in *vivid*) ;; *) insmod $f 2>/dev/null;; esac; done; done
    insmod gluur-parts.ko linked=0 || dmesg | tail; ls /dev/media* /dev/video* /dev/v4l-subdev*
    M=/sys/module/gluur_parts/parameters/mode
    # The emulated processor encodes, so: few large pictures, more small ones.
    ./gluur test-video 10 --board raspberry-pi --state /t/parts --fps 2 --complete-every 5 2>&1
    echo 2 >$M; ./gluur test-video 10 --board raspberry-pi --state /t/parts --fps 5 --complete-every 5 2>&1; echo 1 >$M
    echo "== the signal changes and is gone for 4 seconds, so here the pictures per second do not count"
    (sleep 8; echo 2 >$M; sleep 8; echo 0 >$M; sleep 4; echo 1 >$M) &
    ./gluur test-video 30 --board raspberry-pi --state /t/parts --fps 2 --complete-every 5 2>&1 | sed 's/^FAIL  \(.*pictures\/s\)/note  \1/; s/^result: FAIL (1)/result: only that/' | tee changes.txt
    for w in 'width: 1280' 'width: 640' 'signal: None'; do grep -q "$w" changes.txt && echo "ok    seen: $w" || echo "FAIL  not seen: $w"; done
    dmesg | grep gluur-parts
    echo "== the whole server"
    ./gluur run --board raspberry-pi --state /t/state --listen 127.0.0.1:8443 --fps 2 --complete-every 5 >server.txt 2>&1 & p=$!
    n=0; until grep -q 'web: listening' server.txt || [ $n = 60 ]; do sleep 1; n=$((n + 1)); done
    ./gluur-peep 127.0.0.1:8443 2 8 2>&1
    kill $p; sleep 2; cat server.txt;;
esac
echo "== end"
reboot -f
I
chmod 755 "$W/disk/init"
(cd "$W/disk" && find . | cpio -o -H newc --quiet | gzip -1) >"$W/disk.gz"
export LD_LIBRARY_PATH=$NK/machine/root/usr/lib/x86_64-linux-gnu
timeout "${LIMIT:-200}" "$J/vm-arm/host/usr/bin/qemu-system-arm" -machine virt -cpu cortex-a7 -m 768 -smp 2 -nographic -no-reboot -nic none \
    -kernel "$([ -n "$KERNEL" ] && echo "$KERNEL/arch/arm/boot/zImage" || ls "$R"/boot/vmlinuz-*)" -initrd "$W/disk.gz" -append "console=ttyAMA0 quiet panic=-1 mode=$MODE" </dev/null |
    tr -d '\r' >"$J/logs/vm-$MODE$TAG.txt" || true
grep -q '^== end' "$J/logs/vm-$MODE$TAG.txt" && ! grep -q FAIL "$J/logs/vm-$MODE$TAG.txt" && echo "$MODE: passed" || echo "$MODE: NOT passed"
