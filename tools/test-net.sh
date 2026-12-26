#!/bin/bash
# Tests the network settings in a small virtual machine on the build machine:
#   tools/test-net.sh       after tools/build.sh
# Real there: the kernel, the programs ip, udhcpc and wpa_supplicant, and all users and filters. Simulated: the router behind the cable
# (the one of QEMU, without a way out) and the radio (mac80211_hwsim), on which hostapd makes a wireless network.
set -euo pipefail
cd "$(dirname "$0")/.."
. tools/env.sh
M=$NK/machine/root
R=$NK/radio/root
KERNEL=$(ls /boot/vmlinuz-* | tail -1)
K=/lib/modules/${KERNEL#/boot/vmlinuz-}
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
D=$W/disk
mkdir -p "$D"/{bin,sbin,dev,proc,sys,etc,run,m,t,lib,lib64,hidden}
cp "$M/usr/bin/busybox" "$D/bin/busybox"
cp out/x86_64/gluur "$D/hidden/gluur"
cp out/x86_64/gluur-peep "$D/t/"
unset LD_LIBRARY_PATH
for p in wpa_supplicant hostapd; do
    f=$(find "$R" -name $p -type f -perm -u+x | head -1)
    cp "$f" "$D/bin/"
    LD_LIBRARY_PATH=$R/usr/lib/x86_64-linux-gnu ldd "$f" | awk '$2 == "=>" { print $3 } $1 ~ /ld-linux/ { print $1 }' | sort -u |
        while read -r l; do case $l in *ld-linux*) cp -L "$l" "$D/lib64/" ;; *) cp -L "$l" "$D/lib/" ;; esac; done
done
for m in virtio_net net_failover failover virtio_pci virtio virtio_ring virtio_pci_legacy_dev virtio_pci_modern_dev af_packet cfg80211 \
    mac80211 mac80211_hwsim rfkill libarc4 libaes aes_generic aesni-intel ccm ctr cmac gcm crypto_simd cryptd; do
    f=$(find "$K" -name "$m.ko*" | head -1)
    case $f in *.xz) xz -dc "$f" >"$D/m/$m.ko" ;; ?*) cp "$f" "$D/m/" ;; esac
done
cat > "$D/init" <<'INIT'
#!/bin/busybox sh
/bin/busybox --install -s /bin
# As in Alpine. The server gets no PATH from anybody.
mv /bin/ip /bin/udhcpc /bin/wpa_supplicant /sbin/
export PATH=/bin:/sbin LD_LIBRARY_PATH=/lib
mount -t proc proc /proc; mount -t sysfs sys /sys; mount -t devtmpfs dev /dev; mount -t tmpfs run /run
ip link set lo up
echo root:x:0:0::/:/bin/sh >/etc/passwd
ln -s /run/gluur-net/resolv.conf /etc/resolv.conf
for n in 1 2 3 4 5; do for f in /m/*.ko; do insmod $f 2>/dev/null; done; done
# As on a device, only root may look into the folder with the program and into the one with the settings.
chmod 700 /hidden
cd /t
G=/hidden/gluur
is() { if [ "$2" = "$3" ]; then echo "ok    $1"; else echo "FAIL  $1: $2"; fi; }
# Waits for a while until the command prints this.
becomes() { n=0; while :; do v=$(eval "$2"); [ "$v" = "$3" ] || [ $n = ${4:-20} ] && break; sleep 1; n=$((n + 1)); done; is "$1" "$v" "$3"; }
server() { env -u LD_LIBRARY_PATH $G run --board nanokvm-pcie --video off --state /hidden/state --listen "[::]:8443" --network-trial 25 "$@" >server.txt 2>&1 & echo $! >server.pid
    n=0; until grep -q 'web: listening' server.txt || [ $n = 30 ]; do sleep 1; n=$((n + 1)); done; }
api() { ./gluur-peep 127.0.0.1:8443 - api "$@"; }
v4() { ip -4 -o addr show dev $1 | awk '{ print $4 }'; }
way() { ip route | grep "^default.*dev $1 " | tr -s ' ' | sed 's/ *$//'; }
state() { api GET /api/network; }
phase() { state | grep -o '"phase":"[a-z]*"'; }
helper() { pidof $1 | wc -w; }
P=/run/gluur-net
# The number of the process of this role.
role() { for p in /proc/[0-9]*; do [ "$(tr "\0" " " <$p/cmdline 2>/dev/null | cut -d " " -f 2,3)" = "role $1" ] && basename $p; done; }
echo "== without the option nothing changes"
ip addr add 10.0.2.99/24 dev eth0; ip link set eth0 up
server; sleep 3
code=$(sed -n 's/^Setup code: //p' server.txt)
is "the address stays" "$(v4 eth0)" 10.0.2.99/24
is "no program was started" "$(helper udhcpc)$(helper wpa_supplicant)" 00
is "the page knows" "$(./gluur-peep 127.0.0.1:8443 "$code" api GET /api/network | sed -n 1p)" '{"possible":false}'
kill $(cat server.pid); sleep 2
echo "== the address of a router, on a port that comes after the server"
rmmod virtio_net; server --network on; sleep 3
is "no port" "$(v4 eth0 2>/dev/null)" ""
insmod /m/virtio_net.ko
becomes "the address" "v4 eth0" 10.0.2.15/24
# The router of QEMU gives nothing else when it has no way out. The one of the wireless network below does.
is "without a router there is no way out" "$(way eth0)" ""
state
echo "== the rights"
for p in $(pidof udhcpc); do grep '^Uid\|^Cap[EA]\|^NoNew\|^Seccomp:' /proc/$p/status | tr -s '\t\n' '  '; echo; done
is "the program has a user of its own" "$(awk '/^Uid/ { print $2 $3 $4 }' /proc/$(pidof udhcpc | cut -d ' ' -f 1)/status)" 810581058105
is "and only three rights" "$(awk '/^CapEff/ { print $2 }' /proc/$(pidof udhcpc | cut -d ' ' -f 1)/status)" 0000000000003400
is "none of them to others" "$(awk '/^CapEff/ { print $2 }' /proc/$(role web)/status)" 0000000000000000
env -u LD_LIBRARY_PATH $G test-roles --board nanokvm-pcie --state /tmp/roles --network on | grep ' net \|FAIL\|result'
echo "== settings that nobody confirms"
F='"address":"10.0.2.77","prefix":24,"router":"10.0.2.2","dns":["10.0.2.3","9.9.9.9"]'
is "a router somewhere else is refused" "$(api POST /api/network '{"password":"","wired":{"address":"10.0.2.77","prefix":24,"router":"10.0.3.2","dns":[]},"wireless":null}' | grep -o '"error":"[a-z-]*"')" '"error":"network"'
api POST /api/network "{\"password\":\"\",\"wired\":{$F},\"wireless\":null}" >/dev/null
becomes "the new address" "v4 eth0" 10.0.2.77/24
is "on trial" "$(phase)" '"phase":"trial"'
is "the name servers" "$(cat /etc/resolv.conf | tr '\n' ' ')" "nameserver 10.0.2.3 nameserver 9.9.9.9 "
is "no udhcpc" "$(helper udhcpc)" 0
becomes "the old address comes back" "v4 eth0" 10.0.2.15/24 40
is "the page says so" "$(state | grep -c '"cameBack":true')" 1
echo "== settings that somebody confirms"
api POST /api/network "{\"password\":\"\",\"wired\":{$F},\"wireless\":null}" >/dev/null
becomes "the new address" "phase" '"phase":"trial"'
is "somebody keeps it" "$(api POST /api/network/keep '{}' | grep -o '"phase":"[a-z]*"')" '"phase":"stored"'
sleep 27
is "it stays" "$(v4 eth0) $(way eth0)" "10.0.2.77/24 default via 10.0.2.2 dev eth0 metric 100"
is "only the role can read the file" "$(stat -c '%u %a' /hidden/state/net/settings)" "8105 600"
echo "== without the server the network stays"
kill $(cat server.pid); sleep 3
is "the address" "$(v4 eth0)" 10.0.2.77/24
ip addr flush dev eth0
server --network on
becomes "after a new start too" "v4 eth0" 10.0.2.77/24
echo "== a wireless network"
printf 'interface=wlan1\ndriver=nl80211\nssid=Gluur "1"\nhw_mode=g\nchannel=1\nwpa=2\nwpa_key_mgmt=WPA-PSK\nrsn_pairwise=CCMP\nwpa_passphrase=pass"word}{#\n' >ap.conf
ip addr add 10.9.9.1/24 dev wlan1 2>/dev/null
hostapd ap.conf >ap.txt 2>&1 &
sleep 2; ip addr show dev wlan1 | grep -q 10.9.9.1 || ip addr add 10.9.9.1/24 dev wlan1
printf 'start 10.9.9.50\nend 10.9.9.60\ninterface wlan1\nlease_file /t/leases\nopt subnet 255.255.255.0\nopt router 10.9.9.1\nopt dns 10.9.9.1\n' >dhcpd.conf; touch leases
udhcpd -f dhcpd.conf >dhcpd.txt 2>&1 &
sleep 1
api POST /api/network/scan '{}' | tee scan.txt
is "the device sees it" "$(grep -c '"network":"Gluur \\"1\\""' scan.txt)" 1
is "the radio is off again" "$(helper wpa_supplicant)" 0
wifi() { echo "{\"password\":\"\",\"wired\":{$F},\"wireless\":{\"network\":\"Gluur \\\"1\\\"\",\"open\":false,\"secret\":$1,\"hidden\":false,\"address\":null}}"; }
echo "== with a wrong password"
api POST /api/network "$(wifi '"wrong password"')" >/dev/null
becomes "on trial" phase '"phase":"trial"'; sleep 6
is "not connected" "$(state | grep -o '"wireless":true' | wc -l) $(v4 wlan0)" "2 "
is "the cable works" "$(v4 eth0)" 10.0.2.77/24
becomes "the radio is off again" "helper wpa_supplicant" 0 40
echo "== with the right one"
api POST /api/network "$(wifi '"pass\"word}{#"')" >/dev/null
becomes "an address over the radio" "v4 wlan0 | cut -d . -f 1-3" 10.9.9 20
becomes "the cable goes first" "way wlan0" "default via 10.9.9.1 dev wlan0 metric 200"
becomes "the name servers of both" "cat /etc/resolv.conf | tr '\n' ' '" "nameserver 10.0.2.3 nameserver 9.9.9.9 nameserver 10.9.9.1 "
state; is "the page shows the network" "$(state | grep -c '"network":"Gluur \\"1\\"","strength":-')" 1
is "it stays" "$(api POST /api/network/keep '{}' | grep -o '"phase":"[a-z]*"')" '"phase":"stored"'
(state; cat server.txt; cat /proc/[0-9]*/cmdline; for f in $P/*; do [ -f $f ] && [ $f != $P/event ] && [ -n "$(find $f -perm +044)" ] && cat $f; done) >seen.txt 2>/dev/null
is "the password is nowhere to be seen" "$(grep -c 'word}{#\|7061737322776f72' seen.txt)" 0
is "only the role can read it" "$(stat -c '%u %a' $P/radio.conf)" "8105 600"
echo "== the helpers and the role are killed"
kill -9 $(pidof wpa_supplicant); sleep 1
becomes "the radio program comes back" "helper wpa_supplicant" 1
becomes "and the connection" "state | grep -c '\"network\":\"Gluur ..1..\",\"strength\":-'" 1
kill -9 $(role net); sleep 3
becomes "one of each after the role was killed" "helper wpa_supplicant; helper udhcpc" "$(printf '1\n1')"
becomes "both addresses" "v4 eth0; v4 wlan0 | cut -d . -f 1-3" "$(printf '10.0.2.77/24\n10.9.9')"
becomes "the known password still works" "state | grep -c '\"network\":\"Gluur ..1..\",\"strength\":-'" 1
echo "== the same network with WPA3"
kill $(pidof hostapd); sleep 1; sed -i 's/^wpa_key_mgmt=.*/wpa_key_mgmt=SAE\nieee80211w=2/; s/^wpa_passphrase=/sae_password=/' ap.conf
hostapd ap.conf >ap3.txt 2>&1 &
sleep 2; ip addr show dev wlan1 | grep -q 10.9.9.1 || ip addr add 10.9.9.1/24 dev wlan1
becomes "the device is in it" "state | grep -c '\"network\":\"Gluur ..1..\",\"strength\":-'" 1 40
echo "== the radio off"
api POST /api/network "{\"password\":\"\",\"wired\":{$F},\"wireless\":null}" >/dev/null
becomes "on trial" phase '"phase":"trial"'
is "off" "$(helper wpa_supplicant) $(helper udhcpc) $(v4 wlan0)" "0 0 "
is "it stays" "$(api POST /api/network/keep '{}' | grep -o '"phase":"[a-z]*"')" '"phase":"stored"'
is "the password is forgotten" "$(grep -c 'word}{#' /hidden/state/net/settings)" 0
is "nothing else ended" "$(grep -c 'ended\|refused' server.txt)" 2
grep 'net:\|start:\|net role' server.txt
tail -n 5 ap.txt ap3.txt dhcpd.txt
echo "== end"
reboot -f
INIT
chmod 755 "$D/init"
(cd "$D" && find . | cpio -o -H newc --quiet | gzip -1) >"$W/disk.gz"
export LD_LIBRARY_PATH=$M/usr/lib/x86_64-linux-gnu
KVM=; [ -w /dev/kvm ] && KVM="-enable-kvm -cpu host"
# shellcheck disable=SC2086
timeout "${LIMIT:-500}" "$M/usr/bin/qemu-system-x86_64" -L "$M/usr/share/qemu" -L "$M/usr/share/seabios" $KVM -m 512 -smp 1 -nographic -no-reboot \
    -nic user,model=virtio-net-pci,restrict=on -kernel "$KERNEL" -initrd "$W/disk.gz" -append "console=ttyS0 quiet panic=-1 net.ifnames=0" </dev/null |
    tr -d '\r' | tee out/net.txt
grep -q '^== end' out/net.txt && ! grep -q '^FAIL' out/net.txt
