#!/bin/bash
# Tests the Debian package in a small virtual machine with Debian for ARM with 64 bits, on the build machine:
#   tools/test-deb.sh       after tools/build-deb.sh
# Real there: dpkg, systemd, the users and the program. There is no Raspberry Pi, so the picture is the one for tests, made by the processor.
# The first time it downloads the packages of the machine; apt checks their signatures.
set -euo pipefail
cd "$(dirname "$0")/.."
. tools/env.sh
D=$NK/machine/arm64
if [ ! -e "$D/done" ]; then
    mkdir -p "$D"/{state/lists/partial,cache/archives/partial,debs,qemu-debs,qemu,kernel}
    (cd "$D/qemu-debs"
        apt-get install -s --no-install-recommends qemu-system-arm | awk '/^Inst/ { print $2 }' | xargs apt-get download
        for f in *.deb; do dpkg -x "$f" ../qemu; done)
    : >"$D/status"
    echo "deb [arch=arm64 signed-by=/usr/share/keyrings/debian-archive-keyring.gpg] http://deb.debian.org/debian trixie main" >"$D/sources.list"
    apt=(-o "Dir::State=$D/state" -o "Dir::State::status=$D/status" -o "Dir::Cache=$D/cache" -o "Dir::Etc::sourcelist=$D/sources.list"
        -o Dir::Etc::sourceparts=/dev/null -o APT::Architecture=arm64 -o APT::Architectures=arm64)
    apt-get "${apt[@]}" -qq update
    essential=$(apt-cache "${apt[@]}" dumpavail | awk '/^Package:/ { p = $2 } /^Essential: yes/ { print p }')
    # shellcheck disable=SC2086
    apt-get "${apt[@]}" install -s --no-install-recommends $essential base-passwd systemd-sysv systemd iproute2 mawk |
        awk '/^Inst/ { print $2 }' | sort -u >"$D/list"
    (cd "$D/debs" && xargs apt-get "${apt[@]}" download <"$D/list")
    kernel=$(apt-cache "${apt[@]}" depends linux-image-arm64 | awk '/Depends: linux-image/ { print $2; exit }')
    (cd "$D" && apt-get "${apt[@]}" download "$kernel" && dpkg -x "$kernel"_*.deb kernel && rm "$kernel"_*.deb)
    touch "$D/done"
fi
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
R=$W/root
mkdir -p "$R/debs" "$R/new"
for f in "$D"/debs/*.deb; do dpkg-deb --fsys-tarfile "$f" | tar -x --no-same-owner --no-same-permissions --keep-directory-symlink -C "$R"; done
cp "$D"/debs/*.deb "$R/debs/"
cp out/deb/gluur_*_arm64.deb "$R/new/gluur.deb"
# The same package as a later version, to see an upgrade.
dpkg-deb -R out/deb/gluur_*_arm64.deb "$W/later"
sed -i 's/^Version: .*/&+later/' "$W/later/DEBIAN/control"
dpkg-deb --root-owner-group -Znone --build "$W/later" "$R/new/later.deb" >/dev/null
cp out/aarch64/gluur-peep "$R/new/"
cat >"$R/new/test.sh" <<'TEST'
#!/bin/bash
export PATH=/usr/sbin:/usr/bin:/sbin:/bin DEBIAN_FRONTEND=noninteractive
cd /new
is() { if [ "$2" = "$3" ]; then echo "ok    $1"; else echo "FAIL  $1: \"$2\", not \"$3\""; fi; }
wait_for() { n=0; until journalctl -u gluur --since "$2" -o cat | grep -q "$1" || [ $n = 60 ]; do sleep 1; n=$((n + 1)); done; [ $n -lt 60 ] && echo "ok    the log says: $1" || { echo "FAIL  the log does not say: $1"; journalctl -u gluur -o cat | tail -30; }; }
# There is no `ps` here. Prints the user and the arguments of each of our processes.
ours() { for p in /proc/[0-9]*; do a=$(tr '\0' ' ' <$p/cmdline 2>/dev/null); case $a in /usr/bin/gluur\ *|/proc/self/exe\ *|*/gluur\ role\ *) echo "$(awk '/^Uid/ { print $2 }' $p/status) $a";; esac; done; }
listens() { ss -Hltn | grep -c ':8443'; }
echo "== somebody else has one of the numbers"
echo 'other:x:8103:8103::/:/bin/false' >>/etc/passwd
dpkg -i gluur.deb >out.txt 2>&1; is "it is not installed" "$(grep -c '8103 already belongs to "other"' out.txt)" 1
sed -i '/^other:/d' /etc/passwd; dpkg -P gluur >/dev/null 2>&1
echo "== install"
dpkg -i gluur.deb 2>&1 | tee out.txt; is "dpkg is content" "$(dpkg-query -W -f '${Status}' gluur)" "install ok installed"
is "the users have their numbers" "$(getent passwd gluur-web gluur-video gluur-input gluur-drive gluur-net gluur-screen gluur-look gluur-acme | cut -d: -f3 | tr '\n' ' ')" "8101 8102 8103 8104 8105 8106 8107 8108 "
is "it does not run yet" "$(systemctl is-active gluur; systemctl is-enabled gluur; listens)" "inactive
disabled
0"
systemd-analyze verify gluur.service 2>&1 | grep gluur; echo "ok    systemd read the service"
is "the lines for each PiKVM are there" "$(grep -l dr_mode=peripheral /usr/share/doc/gluur/config-pikvm-*.txt | wc -l | tr -d ' ')" 3
is "the modules are loaded at the start" "$(grep -v '#' /usr/lib/modules-load.d/gluur.conf | tr '\n' ' ')" "libcomposite i2c-dev "
echo "== the password before the first start, as in README.Debian"
install -d -m 700 /root/gluur /root/gluur-system
cp /usr/share/doc/gluur/gluur.toml.example /root/gluur/gluur.toml
sed -i 's/^#\[admin\]/[admin]/; /^#\[admin\]\|^\[admin\]/,/^#password = /{s/^#name = /name = /; s/^#password = .*/password = "only for this test"/}' /root/gluur/gluur.toml
gluur import-config --from /root/gluur --state /var/lib/gluur --system-out /root/gluur-system --root-password off; is "it is taken" $? 0
is "the file with the password is gone" "$(ls /root/gluur/gluur.toml 2>/dev/null)" ""
sed -i 's/\[::\]:8443"/[::]:8443 --video-input pattern --fps 1"/' /etc/default/gluur
t=$(date '+%F %T'); systemctl enable --now gluur; wait_for 'web: listening' "$t"
is "nobody can become the administrator any more" "$(journalctl -u gluur -o cat | grep -c 'no user yet')" 0
sleep 5; is "it runs" "$(systemctl is-active gluur)$(listens)" active1
is "each process has its own user" "$(ours | awk '/ role / { print $1 }' | sort | tr '\n' ' ')" "8101 8102 8103 8104 "
is "it never started again" "$(systemctl show gluur -p NRestarts --value)" 0
journalctl -u gluur -o cat | tail -12
echo "== buttons without the pins of a Raspberry Pi"
sed -i 's/--fps 1"/--fps 1 --power-button 23 --reset-button 27"/' /etc/default/gluur
t=$(date '+%F %T'); systemctl restart gluur; wait_for 'no power buttons: there is no GPIO chip pinctrl-bcm2835 or' "$t"; wait_for 'web: listening' "$t"
echo "== upgrade"
before=$(systemctl show gluur -p MainPID --value); t=$(date '+%F %T')
dpkg -i --force-confold later.deb 2>&1 | tail -3; wait_for 'web: listening' "$t"
is "the new version runs" "$([ "$(systemctl show gluur -p MainPID --value)" != "$before" ] && systemctl is-active gluur)" active
is "the settings stay" "$(grep -c "pattern --fps 1" /etc/default/gluur) $(ls /var/lib/gluur/web/users.toml /var/lib/gluur/web/auth.toml 2>/dev/null | wc -l | tr -d ' ')" "1 1"
echo "== the whole way for somebody who sets it up in the browser"
systemctl stop gluur; is "it stops in order" "$(systemctl show gluur -p Result --value)$(ours | wc -l)" success0
rm -rf /var/lib/gluur; t=$(date '+%F %T'); systemctl start gluur; wait_for 'no user yet' "$t"
timeout 100 ./gluur-peep 127.0.0.1:8443 1 6 2>&1 | grep 'viewer 1\|the test\|^FAIL' | head -12 | sed 's/^FAIL /info /'
is "a viewer got a picture" "$(journalctl -u gluur -o cat | grep -c 'a viewer ended; .* in software: [1-9]' | sed 's/[1-9].*/some/')" some
echo "== remove"
dpkg -r gluur 2>&1 | tail -2; is "nothing runs" "$(systemctl is-active gluur; ours | wc -l)" "inactive
0"
is "the settings stay" "$(ls -d /var/lib/gluur /etc/default/gluur | wc -l | tr -d ' ')" 2
dpkg -P gluur 2>&1 | tail -2; is "after a purge nothing is left" "$(ls -d /var/lib/gluur /etc/default/gluur /usr/bin/gluur /etc/systemd/system/*/gluur.service 2>/dev/null)" ""
echo "== end"
systemctl poweroff --force --force
TEST
cat >"$R/new/test.service" <<'UNIT'
[Unit]
Description=test
After=basic.target systemd-journald.service
[Service]
Type=oneshot
ExecStart=/bin/bash /new/test.sh
StandardOutput=tty
StandardError=tty
TTYPath=/dev/console
UNIT
cat >"$R/init" <<'INIT'
#!/bin/bash
export PATH=/usr/sbin:/usr/bin:/sbin:/bin DEBIAN_FRONTEND=noninteractive
mount -t proc proc /proc; mount -t sysfs sys /sys; mount -t devtmpfs dev /dev
# As `debootstrap` does it: the files are there, and now each package is set up in order.
chown -R 0:0 /etc /usr /var 2>/dev/null
{ touch /var/lib/dpkg/status; mkdir -p /var/lib/dpkg/{info,updates,triggers}
cd /debs; dpkg --force-depends -i base-passwd_*.deb; dpkg --force-depends -i base-files_*.deb
dpkg --force-depends --unpack ./*.deb; dpkg --configure --pending --force-configure-any --force-depends; dpkg --configure -a; } >/debs/log 2>&1
n=$(dpkg-query -W -f '${db:Status-Abbrev}\n' | grep -vc '^ii')
[ "$n" = 0 ] || { echo "FAIL  $n packages of the machine are not set up"; tail -30 /debs/log; }
rm -f /debs/*.deb; cp /new/test.service /etc/systemd/system/; mkdir -p /etc/systemd/system/multi-user.target.wants
ln -sf /etc/systemd/system/test.service /etc/systemd/system/multi-user.target.wants/; systemctl set-default multi-user.target >/dev/null 2>&1
echo gluur-test >/etc/hostname; systemctl mask getty@tty1 serial-getty@ttyAMA0 >/dev/null 2>&1
exec /usr/lib/systemd/systemd --show-status=no
INIT
chmod 755 "$R/init"
(cd "$R" && find . | cpio -o -H newc -R 0:0 --quiet | gzip -1) >"$W/disk.gz"
rm -rf "$R"
export LD_LIBRARY_PATH=$D/qemu/usr/lib/x86_64-linux-gnu:$NK/machine/root/usr/lib/x86_64-linux-gnu
timeout "${LIMIT:-570}" "$D/qemu/usr/bin/qemu-system-aarch64" -L "$D/qemu/usr/share/qemu" -machine virt -cpu cortex-a72 -m 2048 -smp 4 -nographic \
    -no-reboot -nic none -kernel "$(ls "$D"/kernel/boot/vmlinuz-* | tail -1)" -initrd "$W/disk.gz" \
    -append "console=ttyAMA0 quiet panic=-1" </dev/null | tr -d '\r' | sed -n '1,/^== end/p' | tee out/deb.txt
grep -q '^== end' out/deb.txt && ! grep -q '^FAIL' out/deb.txt
