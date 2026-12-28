#!/bin/bash
# Tests updates of the whole system with the board part of the NanoKVM, in a small virtual machine on the build machine:
#   tools/test-systems.sh       after tools/build.sh
#   tools/test-systems.sh github VERSION
# The second one gets the public file of this version from GitHub, with the program that people use, and needs the internet. The program must say
# that it is older: build it with GLUUR_VERSION and put it at out/github/gluur.
# Real there: the chip and the program of the card, an SD card as /dev/mmcblk0 with its partitions, and the drivers of the kernel for both.
# Simulated: the card itself by QEMU, the boot loader by tools/card.py, and the kernels, which are only numbers. The kernel that runs is
# another one than on the card, but the calls that the one of the card does not have are missing here too.
set -euo pipefail
cd "$(dirname "$0")/.."
. tools/env.sh
M=$NK/machine/root
B=$NK/machine/riscv64/root
K=$(echo "$B"/usr/lib/modules/*)
S=out/x86_64/gluur-sign
W=$(mktemp -d)
SITE=
trap '[ -z "$SITE" ] || kill $SITE; rm -rf "$W"' EXIT
ONLY=${1:-}
OUT=out/systems${ONLY:+-$ONLY}.txt
: >$OUT
mkdir -p "$W/disk"/{bin,dev,proc,sys,etc,m,t,run,now,state,x} "$W/more/t"
cp "$B/usr/bin/busybox" "$W/disk/bin/busybox"
cp out/test/riscv64/gluur out/riscv64/gluur-peep "$W/disk/t/"
[ -z "$ONLY" ] || cp out/github/gluur "$W/disk/t/gluur"
for m in failover net_failover virtio_net mmc_core mmc_block sdhci sdhci-pci cqhci ext4 jbd2 mbcache crc16 crc32c_generic libcrc32c crc32c-generic; do
    f=$(find "$K" -name "$m.ko.xz")
    [ -z "$f" ] || xz -dc "$f" >"$W/disk/m/$m.ko"
done
"$S" test-key "$W/key"
"$S" public "$W/key.pub" >"$W/disk/t/update.pub"
cat >"$W/disk/init" <<'INIT'
#!/bin/busybox sh
/bin/busybox --install -s /bin
export PATH=/bin
# The kernel of the card does not have all calls. PID 1 goes on as the same script.
[ "${1:-}" = old ] || exec /t/gluur-peep old-kernel /init old
mount -t proc proc /proc; mount -t sysfs sys /sys; mount -t devtmpfs dev /dev
ip link set lo up
echo root:x:0:0::/:/bin/sh >/etc/passwd
for n in 1 2 3 4 5; do for f in /m/*.ko; do insmod $f 2>/dev/null; done; done
n=0; until [ -b /dev/mmcblk0p9 ] || [ $n = 60 ]; do sleep 1; n=$((n + 1)); done
get() { tr ' ' '\n' </proc/cmdline | sed -n "s/^$1=//p"; }
step=$(get step)
case $step in fetch | github)
    ip link set eth0 up; ip addr add 10.0.2.15/24 dev eth0; ip route add default via 10.0.2.2
    echo nameserver 10.0.2.3 >/etc/resolv.conf;;
esac
D=/dev/mmcblk0p
is() { if [ "$2" = "$3" ]; then echo "ok    $1"; else echo "FAIL  $1: \"$2\", not \"$3\""; fi; }
says() { n=0; until grep -q "$1" /up.txt || [ $n = 90 ]; do sleep 1; n=$((n + 1)); done
    if [ $n -lt 90 ]; then echo "ok    it says: $1"; else echo "FAIL  it does not say: $1"; cat /up.txt; fi; }
A=127.0.0.1:8443
server() { /t/gluur run --board nanokvm-cube --video off --state /state/s --versions /state/v --update-key "$(cat /t/update.pub)" \
    --system-version /now/etc/version --system-stays /run/stays --restart-with /t/restart --listen $A "$@" >/up.txt 2>&1 & says "${ready:-web: listening}"; }
api() { /t/gluur-peep $A api GET /api/update; }
version() { api | sed -n 's/.*"version":"\([^"]*\)".*/\1/p'; }
has() { if api | grep "$1" >/dev/null; then echo "ok    it has $1"; else echo "FAIL  it does not have $1"; api; fi; }
refuses() { if /t/gluur-peep $A update $1 | grep "\"error\":\"$2\"" >/dev/null; then echo "ok    refused: $2"; else echo "FAIL  not refused: $2"; cat /up.txt; fi; }
printf '#!/bin/sh\nexec >/dev/console 2>&1\necho "ok    the device restarts"; grep "^start:\\|^update:" /up.txt; cd /; umount /state; umount /now; sync; poweroff -f\n' >/t/restart; chmod 755 /t/restart
echo "== $step"; : >/up.txt
ls /dev/mmcblk0p* | wc -l
if [ "$step" = make ]; then
    for p in 2 7 8; do mke2fs ${D}$p $([ $p = 7 ] && echo 4096) >/dev/null; done
    for v in 2:1.0.0 7:1.1.0; do mount -t ext4 ${D}${v%:*} /x && mkdir /x/etc && echo ${v#*:} >/x/etc/version; umount /x; done
    sync; echo "== end"; poweroff -f
fi
case $(get gluur.system) in a) now=2 other=7;; b) now=7 other=2;; esac
mount -o ro -t ext4 $D$now /now; mount -t ext4 ${D}8 /state; cd /state
# What the page does after the button. The one login stays, because the end of a session ends this too.
fetch() { /t/gluur-peep $A fetch system "$1" | grep -v '^result: '; }
case $step in
fetch)
    server --look-instead "$(cat /t/option)"; before=$(head -c 4194304 ${D}2 | md5sum)
    is "to another site" "$(fetch 1.1.0)" "failed site"
    is "into the own network" "$(fetch 1.1.0)" "failed name"
    is "cut off" "$(fetch 1.1.0)" "failed cut"
    is "another file" "$(fetch 1.1.0)" "failed sum"
    is "an older one" "$(fetch 0.9.0)" "error old"
    is "no other version" "$(fetch 1.1.1)" "failed unlisted"
    is "the system that runs was not touched" "$(head -c 4194304 ${D}2 | md5sum)" "$before"
    fetch 1.1.0
    sleep 100; echo "FAIL  no restart"; cat /up.txt;;
github)
    /t/gluur run --board nanokvm-cube --video off --state /state/s --versions /state/v --system-version /now/etc/version \
        --system-stays /run/stays --restart-with /t/restart --listen $A >/up.txt 2>&1 & says 'web: listening'
    api; echo; free -m; date +%s; fetch "$(get version)"; date +%s; free -m
    sleep 100; echo "FAIL  no restart"; cat /up.txt;;
update)
    server; has '"system":"1.0.0"'; has '"new":false'
    /t/gluur-peep $A update /t/system.update
    sleep 100; echo "FAIL  no restart"; cat /up.txt;;
trial)
    is "the guard waits" "$(ls /run)" ""
    reads() { set -- $(cat /sys/block/mmcblk0/mmcblk0p2/stat /sys/block/mmcblk0/mmcblk0p7/stat /sys/block/mmcblk0/mmcblk0p8/stat /sys/block/mmcblk0/stat | awk '{ print $1 }'); echo $(($4 - $1 - $2 - $3)); }
    before=$(reads)
    # Nobody comes, and there is no network.
    server; says 'this system works and stays'; sleep 1
    after=$(reads); if [ $((after - before)) -ge 3 ]; then echo "ok    the mark was read from the card, $((after - before)) times"; else echo "FAIL  the mark came from the memory: $before, $after"; fi
    is "the guard knows it" "$(cat /run/stays)" stays; has '"system":"1.1.0"'; has '"new":true';;
other)
    before=$(dd if=/dev/mmcblk0 bs=512 skip=98304 count=1025 2>/dev/null | md5sum)
    server; has '"system":"1.0.0"'; has '"system_unchosen":true'; has '"system_failed":"1.1.0"'; has '"why":"later"'
    refuses /t/system.update trial
    is "the mark stays" "$(dd if=/dev/mmcblk0 bs=512 skip=98304 count=1025 2>/dev/null | md5sum)" "$before"
    /t/gluur-peep $A visit "$(version)"; says 'this system works and stays'
    mount -o ro -t ext4 $D$other /x; is "the other system is in use" $? 0; before=$(md5sum <${D}6)
    refuses /t/system.update storage; grep '^update:' /up.txt
    is "its kernel stays" "$(md5sum <${D}6)" "$before"; umount /x
    /t/gluur-peep $A update /t/system.update
    sleep 100; echo "FAIL  no restart"; cat /up.txt;;
unused)
    # Another program has the port, so the server cannot get ready.
    nc -l -p 8443 >/dev/null & sleep 1
    ready='the web role ended'; server --trial-time 20; says 'the new system was not ready in time'; sleep 30; echo "FAIL  no restart"; cat /up.txt;;
back)
    server; has '"system":"1.0.0"'; has '"system_failed":"1.1.0"'; has '"why":"timeout"'; has '"system_unchosen":false';;
older)
    server; says 'only the server can be updated: partition 6'; has '"system":null'; has '"possible":true'
    refuses /t/system.update no-systems;;
esac
echo "== end"; cd /; killall gluur; sleep 3; sync; umount /state; poweroff -f
INIT
chmod 755 "$W/disk/init"
pack() { (cd "$1" && find . | cpio -o -H newc --quiet | gzip -1) >>"$W/disk.gz"; }
pack "$W/disk"
export LD_LIBRARY_PATH=$M/usr/lib/x86_64-linux-gnu
NET="-nic none -netdev user,id=net -device virtio-net-pci,netdev=net,romfile="
card() { python3 tools/card.py "$1" "$W/card" "${@:2}"; }
is() { if [ "$2" = "$3" ]; then echo "ok    $1: $2"; else echo "FAIL  $1: \"$2\", not \"$3\""; fi | tee -a $OUT; }
boot() {
    timeout "${LIMIT:-280}" "$M/usr/bin/qemu-system-riscv64" -machine virt -bios "$M/usr/lib/riscv64-linux-gnu/opensbi/generic/fw_dynamic.bin" -m 512 -smp 1 \
        -nographic -no-reboot ${NIC:--nic none} -device sdhci-pci -drive "if=none,id=card,format=raw,file=$W/card" -device sd-card,drive=card \
        -kernel "$(ls "$B"/boot/vmlinu[xz]-* | tail -1)" -initrd "$W/disk.gz" -append "console=ttyS0 quiet panic=-1 step=$1 ${2:-}" </dev/null \
        | tr -d '\r' | sed -n '/^== /,$p' | tee -a $OUT
}
card make
if [ -n "$ONLY" ]; then
    sed -i 's/ 2:1.0.0 / 2:0.1.0-rc.1 /' "$W/disk/init"
    rm "$W/disk.gz"; pack "$W/disk"
    boot make
    LIMIT=900 NIC="$NET" boot github "gluur.system=a gluur.start=kept version=$2"
    is "the mark" "$(card mark)" "2 a once"
    card get 6 $((16 << 20)) "$W/k"; card get 7 $((256 << 20)) "$W/s"
    curl -sfL -o "$W/public" "https://github.com/gluur/gluur/releases/download/v$2/gluur-nanokvm-$2.update"
    is "B is what the public file has" "$(python3 - "$W" <<'PY'
import hashlib, sys, tomllib
w = sys.argv[1]
d = open(w + "/public", "rb").read()
n = int.from_bytes(d[15:19], "big")
files = tomllib.loads(d[115:115 + n].decode())["files"]
print("yes" if all(hashlib.sha256(open(w + p, "rb").read(f["size"])).hexdigest() == f["sha256"] for f, p in zip(files, ("/k", "/s"))) else "no")
PY
)" yes
    echo "== end of all" | tee -a $OUT
    ! grep -q '^FAIL' $OUT
    exit
fi
boot make
card get 7 $((4 << 20)) "$W/system"
head -c $((8 << 20)) /dev/zero >"$W/zeros"; card put 7 "$W/zeros"
head -c 1500000 /dev/urandom >"$W/kernel"; card put 5 "$W/kernel"
"$S" test-pack "$W/key" --system 1.1.0 9.0.0 nanokvm-cube "$W/more/t/system.update" "$W/kernel" "$W/system"
pack "$W/more"

start() { is "the boot loader starts" "$(card start)" "gluur.system=$1 gluur.start=$2"; }
whole() { card get 6 1500000 "$W/k"; card get 7 $((4 << 20)) "$W/s"; is "B is what the update had" "$(cmp "$W/k" "$W/kernel" && cmp "$W/s" "$W/system" && echo yes)" yes; }
start a kept; boot update "gluur.system=a gluur.start=kept"
is "the mark" "$(card mark)" "2 a once"; whole
start b trial; boot trial "gluur.system=b gluur.start=trial"
is "the mark" "$(card mark)" "4 b"
start b kept; card put 6 "$W/zeros"
start a other; boot other "gluur.system=a gluur.start=other"
is "the mark" "$(card mark)" "6 a once"; whole
start b trial; boot unused "gluur.system=b gluur.start=trial"
start a kept; boot back "gluur.system=a gluur.start=kept"
is "the mark" "$(card mark)" "7 a"
python3 tools/stand-in.py "$W" system 1.1.0 9.0.0 nanokvm-cube "$W/more/t/system.update" away inside cut sum good good >"$W/site.txt" 2>&1 & SITE=$!
until [ -s "$W/option" ]; do sleep 0.2; done
mkdir -p "$W/last/t"; cp "$W/option" "$W/site.der" "$W/last/t/"; pack "$W/last"
card put 6 "$W/zeros"
NIC="$NET" boot fetch "gluur.system=a gluur.start=kept"
is "the mark" "$(card mark)" "8 a once"; whole
is "it never looked for the other site" "$(grep -c example "$W/site.txt")" 0
start b trial; boot trial "gluur.system=b gluur.start=trial"
is "the mark" "$(card mark)" "10 b"
card older-layout; boot older "gluur.system=a gluur.start=kept"
is "all steps came to their end" "$(grep -c '^== end$\|^ok    the device restarts' $OUT)" 9
echo "== end of all" | tee -a $OUT
! grep -q '^FAIL' $OUT
