#!/bin/bash
# Tests what needs root (own users, own folders) in a small virtual machine on the build machine, with the simulated board.
#   tools/test-root.sh [riscv64]       after tools/build.sh
# With riscv64 the machine has the chip and the program of the card. It is slow, so the rates of the pictures mean nothing there.
set -euo pipefail
cd "$(dirname "$0")/.."
. tools/env.sh
M=$NK/machine/root
ARCH=${1:-x86_64}
B=$M; [ $ARCH = riscv64 ] && B=$NK/machine/riscv64/root
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
mkdir -p "$W/disk"/{bin,dev,proc,sys,etc,tmp/test}
cp "$B/usr/bin/busybox" "$W/disk/bin/busybox"
cp out/$ARCH/gluur out/$ARCH/gluur-watch tools/card-live.sh "$W/disk/tmp/test/"
cat > "$W/disk/init" <<'INIT'
#!/bin/busybox sh
/bin/busybox --install -s /bin
export PATH=/bin
mount -t proc proc /proc; mount -t sysfs sys /sys; mount -t devtmpfs dev /dev
ip link set lo up
echo root:x:0:0::/:/bin/sh >/etc/passwd
echo secret >/etc/shadow; chmod 600 /etc/shadow
# Something to open, with the rights that a system without our image gives.
for d in cvi-base cvi-sys cvi-vi cvi-vpss cvi-mipi-rx cvi_vc_enc0 nk-srtp; do mknod -m 600 /dev/$d c 1 3; done
cd /tmp/test
echo "== roles, as on a card"
./gluur test-roles --board nanokvm-pcie --state /tmp/test/state
echo "== server"
BOARD=sim sh card-live.sh 45 30 >live.txt 2>&1 &
n=0; until grep -q 'server runs' live.txt || [ $n = 60 ]; do sleep 1; n=$((n + 1)); done
./gluur-watch 127.0.0.1:8443 "$(sed -n 's/^Setup code: //p' live.txt)" 30 4
wait
cat live.txt
echo "== the other tests of the card"
BOARD=sim sh card-live.sh roles
rm live.txt; touch live.txt
BOARD=sim sh card-live.sh load60 >live.txt 2>&1 &
n=0; until grep -q 'server runs' live.txt || [ $n = 60 ]; do sleep 1; n=$((n + 1)); done
./gluur-watch 127.0.0.1:8443 "$(sed -n 's/^Setup code: //p' live.txt)" 60 4 load 2 1
wait
cat live.txt
echo "== again, with the folder of an earlier run by another user"
mkdir -p old/web; echo '# old' >old/web/tls.key; chmod 600 old/web/tls.key
./gluur run --board sim --state old --listen 127.0.0.1:8444 & sleep 8; kill $!; sleep 1
ls -ln old old/web
echo "== end"
poweroff -f
INIT
chmod 755 "$W/disk/init"
(cd "$W/disk" && find . | cpio -o -H newc --quiet | gzip -1) > "$W/disk.gz"
export LD_LIBRARY_PATH=$M/usr/lib/x86_64-linux-gnu
if [ $ARCH = riscv64 ]; then
    KERNEL=$(ls "$B"/boot/vmlinu[xz]-* | tail -1)
    MACHINE="-machine virt -bios $M/usr/lib/riscv64-linux-gnu/opensbi/generic/fw_dynamic.bin"
else
    KERNEL=$(ls /boot/vmlinuz-* | tail -1)
    MACHINE="-L $M/usr/share/qemu -L $M/usr/share/seabios"
    [ -w /dev/kvm ] && MACHINE="$MACHINE -enable-kvm -cpu host"
fi
# shellcheck disable=SC2086
timeout 400 "$M/usr/bin/qemu-system-$ARCH" $MACHINE -m 512 -smp 1 -nographic -no-reboot -nic none \
    -kernel "$KERNEL" -initrd "$W/disk.gz" -append "console=ttyS0 quiet panic=-1" </dev/null | tr -d '\r' | tee "out/root-$ARCH.txt"
grep -q '^== end' "out/root-$ARCH.txt" && ! grep -q '^FAIL' "out/root-$ARCH.txt"
