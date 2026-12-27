#!/bin/bash
# Tests `gluur import-config` as root, with a real FAT partition, in a small virtual machine on the build machine:
#   tools/test-import.sh       after tools/build.sh
# The program is the one for the card. The kernel is a newer one than on the card.
set -euo pipefail
cd "$(dirname "$0")/.."
. tools/env.sh
M=$NK/machine/root
B=$NK/machine/riscv64/root
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
mkdir -p "$W/disk"/{bin,dev,proc,sys,etc,m,t,card}
cp "$B/usr/bin/busybox" "$W/disk/bin/busybox"
cp out/riscv64/gluur out/riscv64/gluur-peep gluur.toml.example "$W/disk/t/"
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 3650 -subj /CN=kvm.example.org \
    -addext subjectAltName=DNS:kvm.example.org -keyout "$W/disk/t/tls.key" -out "$W/disk/t/tls.crt" 2>/dev/null
openssl x509 -in "$W/disk/t/tls.crt" -noout -fingerprint -sha256 | sed 's/.*=//' >"$W/disk/t/fingerprint"
K=$(echo "$B"/usr/lib/modules/*)
for m in loop fat vfat nls_ascii nls_cp437 nls_iso8859-1 nls_utf8; do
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
for n in 1 2 3; do for f in /m/*.ko; do insmod $f 2>/dev/null; done; done
cd /t
is() { if [ "$2" = "$3" ]; then echo "ok    $1"; else echo "FAIL  $1: '$2' and not '$3'"; fi; }
import() { ./gluur import-config --from /card --state state --system-out state/system >import.txt 2>&1; code=$?; }
owner() { stat -c '%u:%g %a' state/$1; }
begin() { ./gluur run --board sim --state state --listen 127.0.0.1:8443 >server.txt 2>&1 & P=$!; n=0; until grep -q 'web: listening' server.txt || [ $n = 60 ]; do sleep 1; n=$((n + 1)); done; }
# An administrator logs in with this password.
login() { printf '%s' "$1" >gluur-peep.password; ./gluur-peep 127.0.0.1:8443 api GET /api/users 2>&1 | grep -c '"admin"'; }
stop() { kill $P; wait $P; sleep 1; }
admin() { printf '[admin]\r\nname = "admin"\r\npassword = "%s"\r\n' "$1"; }
dd if=/dev/zero of=fat bs=1M count=8 2>/dev/null; mkdosfs -n GLUUR-CONF fat >/dev/null
card() { mount -t vfat -o loop,nosuid,nodev,noexec,umask=077$1 fat /card || echo "FAIL  no FAT partition"; }

echo "== a mistake before anybody is a user"
setup() { ./gluur-peep 127.0.0.1:8443 api GET /api/state 2>&1 | grep -c 'no login: 403'; }
card; { admin "hunter2 hunter2"; echo "colour = 1"; } >/card/gluur.toml
import; is "refused" $code 1; cat /card/result.txt
is "the mark" "$(owner web/setup-closed)" "8101:8101 600"
begin; is "the setup is closed" "$(grep -c 'nobody can do the setup' server.txt)" 1
is "the setup is refused" "$(setup)" 1; stop
umount /card; rmdir /card; import; is "without the folder it stays closed" "$code $(ls state/web/setup-closed)" "0 state/web/setup-closed"; mkdir /card
card; rm /card/gluur.toml /card/result.txt; import; is "without the file it is open" "$code $(ls state/web/setup-closed 2>/dev/null)" "0 "
admin "hunter2 hunter2" >/card/Gluur.toml.TXT; cp gluur.toml.example /card/gluur.toml.example.txt; import
is "a wrong name" "$code $(cat state/web/setup-closed) $(grep -c 'Gluur.toml.TXT' /card/result.txt)" "1 name 1"; cat /card/result.txt
rm /card/Gluur.toml.TXT /card/result.txt; import; is "the example alone" "$code $(ls state/web/setup-closed 2>/dev/null)" "0 "; rm /card/*
./gluur import-config --unreadable --state state; is "a partition that cannot be mounted" "$? $(cat state/web/setup-closed)" "0 unreadable"
import; is "it can be read again" "$code $(ls state/web/setup-closed 2>/dev/null)" "0 "
umount /card; rm -r state gluur-peep.password

echo "== a new device"
card; import; is "nothing to do" "$code $(ls state 2>/dev/null)" "0 "
cp tls.crt /card/TLS.CRT; cp tls.key /card/tls.key
{ admin "first password"; printf '[device]\r\nhostname = "kvm-1"\r\n[ssh]\r\nenabled = false\r\n[network]\r\nmode = "fixed"\r\naddress = "192.0.2.10/24"\r\n'; } >/card/GLUUR.TOML
import; is "imported" $code 0; cat import.txt
is "only the result is left" "$(ls /card)" result.txt
umount /card; card; cat /card/result.txt
is "the result is still there after unmounting" "$(grep -c 'kvm-1' /card/result.txt)" 1
is "no secret is left on the card" "$(grep -c -e 'first password' -e 'PRIVATE KEY' fat)" 0
for f in web/auth.toml web/own-certificate.pem; do is "$f" "$(owner $f)" "8101:8101 600"; done
is net/settings "$(owner net/settings)" "8105:8105 600"
is "the password of root" "$(owner system/root-password) $(cut -c1-3 state/system/root-password)" '0:0 600 $6$'
is "the host name" "$(owner system/hostname) $(cat state/system/hostname)" "0:0 644 kvm-1"
is "no note is left" "$(ls state/imported 2>/dev/null)" ""

echo "== the server with it"
begin
is "nobody else can do the setup" "$(grep -c 'there is no user yet' server.txt)" 0
is "the certificate" "$(grep -c "$(cat fingerprint)" server.txt)" 1
is "the administrator logs in" "$(login "first password")" 1; stop; cat server.txt

echo "== a mistake"
before=$(find state -type f | sort | xargs sha256sum)
{ admin "hunter2 hunter2"; echo "colour = 1"; } >/card/gluur.toml
import; is "refused" $code 1; cat /card/result.txt
is "the line is there, and no secret" "$(grep -c 'line 4' /card/result.txt) $(cat /card/result.txt import.txt | grep -c hunter2)" "1 0"
is "nothing was changed" "$(find state -type f | sort | xargs sha256sum)" "$before"

echo "== the password was forgotten, and the card can only be read"
old=$(cat state/system/root-password); admin "second password" >/card/gluur.toml; umount /card; card ,ro
import; is "imported" $code 0; cat import.txt
after=$(sha256sum <state/web/auth.toml)
import; import; is "not again at each start" "$code $(sha256sum <state/web/auth.toml)" "0 $after"
is "root has another one too" "$([ "$old" != "$(cat state/system/root-password)" ] && echo yes)" yes
begin; is "the new password works" "$(login "second password")" 1
is "the old password no longer works" "$(login "first password")" 0
stop
umount /card; card; import; is "it goes as soon as it can" "$(ls /card) $(ls state/imported 2>/dev/null)" "result.txt "

echo "== the card is full"
admin "third password" >/card/gluur.toml; dd if=/dev/zero of=/card/full bs=64k 2>/dev/null
import; is "imported" "$code $(ls /card)" "0 full
result.txt"
umount /card

echo "== the disk of the device is full"
mkdir small; mount -t tmpfs -o size=16k none small; mkdir small/web; cp state/web/auth.toml small/web/; dd if=/dev/zero of=small/full bs=4k 2>/dev/null
card; admin "fourth password" >/card/gluur.toml; before=$(cd small; find . -type f | sort | xargs sha256sum)
./gluur import-config --from /card --state small --system-out small/system; is "refused" $? 1
is "nothing was changed" "$(cd small; find . -type f | sort | xargs sha256sum)" "$before"
is "the wish is still there" "$(grep -c 'fourth password' /card/gluur.toml)" 1

echo "== a damaged partition"
umount /card; dd if=/dev/urandom of=fat bs=1k seek=4 count=200 conv=notrunc 2>/dev/null
if mount -t vfat -o loop fat /card 2>/dev/null; then timeout 30 ./gluur import-config --from /card --state state --system-out state/system >import.txt 2>&1; is "it ends" "$([ $? -le 1 ] && echo yes)" yes; umount /card; else echo "ok    it cannot be mounted"; fi
echo "== end"
reboot -f
INIT
chmod 755 "$W/disk/init"
(cd "$W/disk" && find . | cpio -o -H newc --quiet | gzip -1) >"$W/disk.gz"
export LD_LIBRARY_PATH=$M/usr/lib/x86_64-linux-gnu
timeout "${LIMIT:-400}" "$M/usr/bin/qemu-system-riscv64" -machine sifive_u -bios "$M/usr/lib/riscv64-linux-gnu/opensbi/generic/fw_dynamic.bin" \
    -m 1024 -smp 2 -nographic -no-reboot -kernel "$(ls "$B"/boot/vmlinu[xz]-* | tail -1)" -initrd "$W/disk.gz" \
    -append "console=ttySIF0 quiet panic=-1" </dev/null | tr -d '\r' | sed '/^== end/q' | tee out/import.txt
grep -q '^== end' out/import.txt && ! grep -q '^FAIL' out/import.txt
