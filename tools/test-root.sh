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
mkdir -p "$W/disk"/{bin,dev,proc,sys,etc,tmp/test,usr/share/fw_vcodec}
head -c 253952 /dev/urandom > "$W/disk/usr/share/fw_vcodec/coda980.bin"
cp "$B/usr/bin/busybox" "$W/disk/bin/busybox"
cp out/$ARCH/gluur out/$ARCH/gluur-peep tools/card-live.sh tools/card-steps.sh "$W/disk/tmp/test/"
# Only this one accepts updates that are signed with keys for tests.
cp out/test/$ARCH/gluur "$W/disk/tmp/test/gluur-test"
# The SSH server of this machine with all that it needs, for a real login. It is not for the chip of the card.
if [ $ARCH = x86_64 ]; then
    for f in /usr/sbin/sshd /usr/lib/openssh/sshd-session /usr/lib/openssh/sshd-auth /usr/bin/ssh /usr/bin/ssh-keygen; do
        for l in "$f" $(ldd "$f" | grep -o '/[^ ]*'); do [ -e "$W/disk$l" ] || { mkdir -p "$W/disk$(dirname "$l")"; cp -L "$l" "$W/disk$l"; }; done
    done
fi
# Updates that are signed with two keys for this test only. The second one belongs to openssl alone, as in a release, and ends the first.
# The new versions are the same program with another number.
S=out/x86_64/gluur-sign
P=out/test/$ARCH/gluur
"$S" test-key "$W/key"
openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-384 -out "$W/offline.pem"
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -keyout "$W/site.pem" -subj "/CN=gluur.github.io" -outform DER -out "$W/disk/tmp/test/site.der" 2>/dev/null
openssl pkey -in "$W/offline.pem" -pubout -out "$W/offline.pub.pem"
"$S" public "$W/key.pub" > "$W/disk/tmp/test/update.pub"
"$S" public "$W/offline.pub.pem" > "$W/disk/tmp/test/offline.pub"
printf '#!/bin/sh\nexit 1\n' > "$W/broken"
"$S" test-pack "$W/key" 9.0.1 sim "$W/disk/tmp/test/good.update" $P
"$S" test-pack "$W/key" 9.0.2 sim "$W/disk/tmp/test/broken.update" "$W/broken"
"$S" prepare --retire "$W/key.pub" 9.0.3 sim "$W/tosign" $P
openssl dgst -sha384 -sign "$W/offline.pem" -out "$W/sig" "$W/tosign"
"$S" finish "$W/tosign" "$W/sig" "$W/offline.pub.pem" "$W/disk/tmp/test/next.update" $P
"$S" test-pack "$W/key" 9.0.4 sim "$W/disk/tmp/test/late.update" $P
# Whole systems for the simulated card. They say that their server is 9.0.0, but it is the same program.
for v in 1.1.0 1.2.0; do
    out/x86_64/gluur-peep card parts $v $P "$W/kernel" "$W/system"
    "$S" test-pack "$W/key" --system $v 9.0.0 sim "$W/disk/tmp/test/system-$v.update" "$W/kernel" "$W/system"
done
rm "$W/kernel" "$W/system"
cat > "$W/disk/init" <<'INIT'
#!/bin/busybox sh
/bin/busybox --install -s /bin
export PATH=/bin
# The kernel of the card does not have all calls. PID 1 goes on as the same script.
[ "${1:-}" = old ] || exec /tmp/test/gluur-peep old-kernel /init old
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
./gluur-peep 127.0.0.1:8443 30 4
wait
cat live.txt
echo "== the other tests of the card"
BOARD=sim sh card-live.sh roles
rm live.txt; touch live.txt
BOARD=sim sh card-live.sh load60 >live.txt 2>&1 &
n=0; until grep -q 'server runs' live.txt || [ $n = 60 ]; do sleep 1; n=$((n + 1)); done
./gluur-peep 127.0.0.1:8443 60 4 load 2 1
wait
cat live.txt
echo "== it always starts"
for i in 1 2 3 4 5 6 7 8; do BOARD=sim sh card-live.sh 1 30 >start.txt 2>&1; grep -q '^ok .*the server runs' start.txt && echo "ok    start $i" || { echo "FAIL  no start $i"; cat start.txt; }; done
echo "== the steps, one by one"
export BOARD=sim
for s in a 1 2 3a 3b 4a 4b 5 6a 6b c1 f3; do sh card-steps.sh $s; done
sh card-steps.sh e1 | sed 's/^FAIL/no engine here:/'
echo "== the reader of the output goes away"
sh card-steps.sh c1 | head -n 2
n=0; until [ "$(tail -n 1 steps.txt | grep -c 'END c1, exit code 0')" = 1 ] || [ $n = 20 ]; do sleep 1; n=$((n + 1)); done
if [ $n -lt 20 ] && grep -q '^result: PASS' result-c1.txt; then echo "ok    the step came to its normal end"; else echo "FAIL  the step was cut off"; tail -n 5 steps.txt; fi
echo "== the record"; cat steps.txt | tail -n 60
unset BOARD
echo "== again, with the folder of an earlier run by another user"
mkdir -p old/web; echo '# old' >old/web/tls.key; chmod 600 old/web/tls.key
./gluur run --board sim --state old --listen 127.0.0.1:8444 & sleep 8; kill $!; sleep 1
ls -ln old old/web
echo "== the virtual drive"
./gluur run --board sim --state drive --images /tmp/test/images --listen "[::]:8445" >drive.txt 2>&1 & P=$!
n=0; until grep -q 'web: listening' drive.txt || [ $n = 60 ]; do sleep 1; n=$((n + 1)); done
./gluur-peep 127.0.0.1:8445 drive
kill $P; sleep 1; cat drive.txt drive/sim/sim-drive.log; ls -ln drive/web
if [ "$(stat -c '%u:%g %a' images)" = "8101:8104 2750" ]; then echo "ok    the folder for images has the right users"; else echo "FAIL  the folder for images: $(stat -c '%u:%g %a' images)"; fi
if grep -q ' /tmp/test/drive' /proc/mounts; then echo "FAIL  others see our mounts"; else echo "ok    others do not see our mounts"; fi
mkdir foreign; echo x >foreign/file
./gluur run --board sim --state drive --images /tmp/test/foreign --listen 127.0.0.1:8445 >drive.txt 2>&1 & P=$!
sleep 5; kill $P; sleep 1; cat drive.txt
if grep -q 'no images, because.*used for something else' drive.txt && grep -q 'web: listening' drive.txt && [ "$(cd foreign; stat -c '%u %a %n' . *)" = "0 755 .
0 644 file" ]; then echo "ok    no folder of somebody else, and the server runs without images"; else echo "FAIL  a folder of somebody else"; ls -lna foreign; fi
echo "== an AI agent"
./gluur run --board sim --state agent --listen 127.0.0.1:8446 >agent.txt 2>&1 & P=$!
n=0; until grep -q 'web: listening' agent.txt || [ $n = 60 ]; do sleep 1; n=$((n + 1)); done
./gluur-peep 127.0.0.1:8446 screenshots agent
./gluur-peep 127.0.0.1:8446 screenshots agent watch
kill $P; sleep 1; rm -f gluur-peep.password; cat agent.txt; ls -l agent-*.jpg
echo "== another process has the video hardware"
sleep 300 3</dev/cvi-vi & holder=$!
./gluur run --board nanokvm-pcie --buttons-at /tmp/test/no-lines --state /tmp/test/inuse --listen 127.0.0.1:8447 >inuse.txt 2>&1 & P=$!
count() { if [ "$(grep -c "$2" inuse.txt)" "$1" "$3" ]; then echo "ok    $(grep -c "$2" inuse.txt) times: $2"; else echo "FAIL  $(grep -c "$2" inuse.txt) times: $2"; cat inuse.txt; fi; }
sleep 12; count -eq 'no video, because the hardware is in use by process' 1; count -eq 'video role' 0; count -eq 'web: listening' 1
kill $holder; sleep 25; count -eq 'the video hardware is there again' 1
# These are no real drivers, so the role ends each time.
count -ge 'video role ended' 1; count -le 'video role ended' 4
kill $P; sleep 2
echo "== the tests of the card with many starts"
# An emulated processor is too slow to say anything about the rate, so `choices` runs only on a real one.
[ "$(uname -m)" = x86_64 ] && fast=yes || fast=
for test in "viewers 5 busy" ${fast:+"choices 3 5" "poor 10" "moving text 6"}; do
    rm live.txt; touch live.txt
    [ "${test%% *}" = moving ] && mode=choices || mode=${test%% *}
    BOARD=sim sh card-live.sh $mode >live.txt 2>&1 & v=$!
    n=0; until grep -q 'server runs' live.txt || [ $n = 60 ]; do sleep 1; n=$((n + 1)); done
    [ "${test%% *}" = moving ] && printf busy >"$(find live-state -name 'sim-*' | head -n 1 | sed 's|/[^/]*$||')/sim-screen"
    ./gluur-peep 127.0.0.1:8443 $test
    kill $v; wait $v
    if grep -q '^FAIL' live.txt || ! grep -q 'ended by a signal' live.txt; then echo "FAIL  the script:"; cat live.txt; else echo "ok    ${test%% *}: the script ends in order after a signal"; fi
    if ps | grep -q '[l]ive-state'; then echo "FAIL  the server is left"; else echo "ok    no server is left"; fi
done
for test in ${fast:+"load short/30 3 load 3" "starts 2/30 3 load 2 1"}; do
    rm live.txt; touch live.txt
    # shellcheck disable=SC2086
    BOARD=sim sh card-live.sh ${test%/*} >live.txt 2>&1 & v=$!
    n=0; until grep -q 'server runs' live.txt || [ $n = 60 ]; do sleep 1; n=$((n + 1)); done
    # shellcheck disable=SC2086
    ./gluur-peep 127.0.0.1:8443 ${test#*/}
    wait $v
    if grep -q '^FAIL' live.txt; then echo "FAIL  the script:"; cat live.txt; else echo "ok    ${test%/*}: the script ends by itself"; fi
done
echo "== the computer changes its screen size"
rm live.txt; touch live.txt
BOARD=sim sh card-live.sh sizes >live.txt 2>&1 & v=$!
n=0; until grep -q 'server runs' live.txt || [ $n = 60 ]; do sleep 1; n=$((n + 1)); done
f=$(find live-state -name sim-size)
size() { printf '%-31s\n' "$1" | dd of="$f" conv=notrunc 2>/dev/null; }
for s in "1920x1080 1920x1080" "720x400 720x400" "1024x768"; do size "$s"; ./gluur-peep 127.0.0.1:8443 sizes "${s%% *}" /tmp; done
# Every new start is another process, and it must have given up its rights too. They have to match those of the first one.
video=$(for p in /proc/[0-9]*; do case "$({ tr '\0' ' ' <"$p/cmdline"; } 2>/dev/null)" in "/tmp/test/gluur role video "*) echo "$p";; esac; done)
is=$(awk '$1 == "Uid:" || $1 == "CapEff:" || $1 == "Seccomp:" { printf "%s ", $2 }' "$video/status")
if [ "$is" = "8102 0000000000000000 2 " ]; then echo "ok    the new video role has no rights"; else echo "FAIL  the new video role: $is"; fi
kill $v; wait $v; rm -f gluur-peep.password
if grep -q '^FAIL' live.txt || ! grep -q 'starts again for 1024x768' live.txt; then echo "FAIL  the script:"; cat live.txt; else echo "ok    sizes: $(grep -c 'starts again for' live.txt) new starts"; fi
echo "== SSH, and the password of root"
cat >apply <<'EOF'
#!/bin/sh
{ echo "uid $(id -u) mask $(umask) arguments $#"; grep SigIgn /proc/self/status; readlink /proc/self/ns/mnt; env; } >/tmp/test/applied.new
mv /tmp/test/applied.new /tmp/test/applied; echo run >>/tmp/test/runs
[ ! -e /tmp/test/fails ]
EOF
chmod 755 apply; rm -f gluur-peep.password
is() { if [ "$2" = "$3" ]; then echo "ok    $1"; else echo "FAIL  $1: '$2' and not '$3'"; fi; }
A=127.0.0.1:8448
./gluur run --board sim --state ssh --system-settings /tmp/test/ssh/system --system-changed /tmp/test/apply --listen $A >ssh.txt 2>&1 & P=$!
n=0; until grep -q 'web: listening' ssh.txt || [ $n = 60 ]; do sleep 1; n=$((n + 1)); done
is "the program runs at the start" "$(cat runs)" run
./gluur-peep $A api GET /api/ssh; n=0; until [ -s ssh/system/root-password ] || [ $n = 20 ]; do sleep 1; n=$((n + 1)); done; sleep 1
is "the hash belongs to root" "$(stat -c '%u:%g %a' ssh/system ssh/system/root-password | tr '\n' ' ')" "0:0 700 0:0 600 "
is "it is a hash" "$(grep -c '^\$6\$rounds=[1-9][0-9]*\$[./0-9A-Za-z]\{16\}\$[./0-9A-Za-z]\{86\}$' ssh/system/root-password)" 1
./gluur-peep $A api POST /api/ssh "{\"on\":true,\"password\":\"$(cat gluur-peep.password)\"}"; sleep 1
is "SSH is on" "$(stat -c '%u:%g %a' ssh/system/ssh) $(cat ssh/system/ssh)" "0:0 644 on"
is "the program is root" "$(head -n 1 applied)" "uid 0 mask 0022 arguments 0"
is "it ends when the terminal does" "$(sed -n 2p applied | tr '\t' ' ')" "SigIgn: 0000000000000000"
is "it sees the files of the system" "$(sed -n 3p applied)" "$(readlink /proc/self/ns/mnt)"
is "it hears no secret" "$(grep -c -v -e '^PATH=' -e '^PWD=' -e '^SHLVL=' -e '^_=' applied)" 3
web=$(for p in /proc/[0-9]*; do case "$({ tr '\0' ' ' <"$p/cmdline"; } 2>/dev/null)" in "/tmp/test/gluur role web "*) echo "$p";; esac; done)
is "the web role does not see the folder" "$(ls "$web/root/system" 2>/dev/null; ls "$web/root")" "$(ls "$web/root")"
touch fails; ./gluur-peep $A api POST /api/ssh '{"on":false}'; rm fails
is "it says when the system fails" "$(grep -c 'apply did not change the system' ssh.txt)" 1
if [ -x /usr/sbin/sshd ]; then
    # A real login with a key from the page. The server of SSH wants that all folders belong to root.
    PATH=/bin:/usr/bin
    echo 'sshd:x:74:74::/run/sshd:/bin/false' >>/etc/passwd; mkdir -p /run/sshd /var/empty; chown 0:0 / /run /run/sshd /var /var/empty /tmp /tmp/test; chmod 755 / /tmp /tmp/test
    ssh-keygen -q -t ed25519 -N '' -C 'my laptop' -f mine; ssh-keygen -q -t ecdsa -N '' -C other -f other; ssh-keygen -q -t ed25519 -N '' -f host
    /usr/sbin/sshd -D -e -f /dev/null -p 2222 -h /tmp/test/host -o ListenAddress=127.0.0.1 -o AuthorizedKeysFile=/tmp/test/ssh/system/authorized_keys -o PasswordAuthentication=no -o KbdInteractiveAuthentication=no -o PermitRootLogin=prohibit-password >sshd.txt 2>&1 & D=$!
    enters() { ssh -F none -p 2222 -i "$1" -o BatchMode=yes -o IdentitiesOnly=yes -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null root@127.0.0.1 echo inside 2>/dev/null || true; }
    word=$(cat gluur-peep.password)
    sleep 2; is "no login without the key" "$(enters mine)" ""
    ./gluur-peep $A api POST /api/ssh/keys "{\"text\":\"$(cat mine.pub)\\n$(cat other.pub)\",\"password\":\"$word\"}"
    is "the keys belong to root" "$(stat -c '%u:%g %a' ssh/system/authorized_keys)" "0:0 600"
    is "a login with the first key" "$(enters mine)" inside; is "a login with the second key" "$(enters other)" inside
    print=$(ssh-keygen -l -f mine.pub | cut -d' ' -f2)
    ./gluur-peep $A api POST /api/ssh/keys/remove "{\"print\":\"$print\",\"password\":\"$word\"}"
    is "no login after it was removed" "$(enters mine)" ""; is "the other key still works" "$(enters other)" inside
    kill $D; wait $D; cat sshd.txt; PATH=/bin
fi
is "no secret in the log" "$(grep -c -e '\$6\$' -e "$(cat gluur-peep.password)" ssh.txt)" 0
kill $P; wait $P; cat ssh.txt; rm -f gluur-peep.password
echo "== updates"
A=127.0.0.1:8446
if ./gluur run --board sim --state up --update-key "$(cat update.pub)" --listen $A 2>&1 | grep 'unknown option --update-key' >/dev/null; then echo "ok    the released program takes no key for tests"; else echo "FAIL  the released program takes a key for tests"; fi
begin() { ./gluur-test run --board sim --state up --versions ${V:-/tmp/test/versions} --update-key "$(cat update.pub)" --update-key "$(cat offline.pub)" --trial-time 60 --listen $A "$@" >>up.txt 2>&1 & P=$!; }
# Waits until a line is there so often.
says() { n=0; until [ "$(grep -c "$2" up.txt)" -ge "$1" ] || [ $n = 60 ]; do sleep 1; n=$((n + 1)); done; if [ $n -lt 60 ]; then echo "ok    $1 times: $2"; else echo "FAIL  not $1 times: $2"; fi; }
none() { n=0; while ps | grep -q '[v]ersions'; do [ $n = 20 ] && break; sleep 1; n=$((n + 1)); done; if [ $n -lt 20 ]; then echo "ok    no process is left"; else echo "FAIL  left:"; ps | grep '[v]ersions'; fi; }
: >up.txt; begin; says 1 'web: listening'
./gluur-peep $A update good.update
says 2 'web: listening'; ./gluur-peep $A visit 9.0.1; says 1 'version 9.0.1 works and stays'
if [ "$(stat -c '%u:%g %a' versions/9.0.1/gluur)" = "0:0 755" ]; then echo "ok    the new program belongs to root"; else echo "FAIL  $(stat -c '%u:%g %a' versions/9.0.1/gluur)"; fi
./gluur-peep $A update broken.update
says 3 'web: listening'; ./gluur-peep $A visit 9.0.1
./gluur-peep $A update next.update; says 4 'web: listening'
# As in a power cut, twice before anybody could look.
for i in 5 6; do kill -9 $P; none; begin; says $i 'web: listening'; done
says 2 'version 9.0.3, on trial'; says 1 'version 9.0.3 did not work'; ./gluur-peep $A visit 9.0.1
if ./gluur-peep $A update late.update | grep '"error":"signature"' >/dev/null; then echo "ok    the ended key no longer counts"; else echo "FAIL  the ended key still counts"; fi
kill $P; none; cat up.txt; ls -ln versions versions/*; cat versions/retired
echo "== the partition for data is missing, or can only be read"
mkdir ro; mount -t tmpfs -o size=60m none ro; cp -r versions ro/; mount -o remount,ro ro
for V in /dev/null/versions /tmp/test/ro/versions /tmp/test/ro/new; do
    : >up.txt; begin --images "$V/images"; says 1 'web: listening'; says 1 'no images, because'
    if [ $V = /tmp/test/ro/versions ]; then v=9.0.1; else v=$(./gluur --version | cut -d" " -f2); fi
    ./gluur-peep $A visit $v; kill $P; none; grep '^start:' up.txt
done
echo "== the partition for the versions is too small for an update"
mkdir small; mount -t tmpfs -o size=8m none small; mkdir -p small/versions/0.0.9; echo old >small/versions/0.0.9/gluur
V=/tmp/test/small/versions; : >up.txt; begin; says 1 'web: listening'
if ./gluur-peep $A update good.update | grep '"error":"no-room"' >/dev/null; then echo "ok    it does not fit"; else echo "FAIL  not refused"; fi
if [ -e $V/0.0.9/gluur ] && [ "$(ls $V)" = 0.0.9 ]; then echo "ok    nothing was changed"; else echo "FAIL  $(ls $V)"; fi
kill $P; none
echo "== two systems on the card"
umount small; rm -f gluur-peep.password; now=$(./gluur --version | cut -d" " -f2)
./gluur-peep card make card 1.0.0 gluur-test
# Starts the device: what the boot loader does, and then the server of that system.
device() { : >up.txt; ./gluur-peep card start card; card/program run --board sim --state card-state --systems /tmp/test/card --versions /tmp/test/card-versions --update-key "$(cat update.pub)" --trial-time 60 --look-instead 127.0.0.1:5300,1,/tmp/test/site.der,100 --listen $A >>up.txt 2>&1 & P=$!; says 1 'web: listening'; }
# The server asks for a restart of the device, and ends.
restarts() { n=0; until [ -e card/restart ] || [ $n = 60 ]; do sleep 1; n=$((n + 1)); done; if [ -e card/restart ]; then echo "ok    the device restarts"; else echo "FAIL  no restart"; kill $P; fi; wait $P; n=0; while ps | grep -q '[c]ard-versions'; do [ $n = 20 ] && break; sleep 1; n=$((n + 1)); done; [ $n -lt 20 ] || echo "FAIL  a process is left"; }
runs() { if ./gluur-peep $A api GET /api/update | grep "\"system\":\"$1\"" >/dev/null; then echo "ok    system $1 runs"; else echo "FAIL  not system $1"; fi; }
device; runs 1.0.0
./gluur-peep $A update system-1.1.0.update; restarts
device; ./gluur-peep $A visit "$now"; says 1 'this system works and stays'; runs 1.1.0
# The power goes before anybody has used the next one. The way back is the one that was kept.
./gluur-peep $A update system-1.2.0.update; restarts
device; kill -9 $P; wait $P; sleep 3; device; runs 1.1.0
./gluur-peep $A api GET /api/update | grep -o '"system_failed":"1.2.0"' || echo "FAIL  it does not say why"
# What the whole machine has sent and opened. A day has 2 to 3 seconds here, and nobody else does anything meanwhile.
sent() { awk '/^Udp:/ && $5 ~ /^[0-9]/ { u = $5 } /^Tcp:/ && $6 ~ /^[0-9]/ { t = $6 } END { print u, t }' /proc/net/snmp; }
a=$(sent); sleep 10; b=$(sent)
if [ "$a" = "$b" ]; then echo "ok    while nobody wants to look for updates, nothing is sent"; else echo "FAIL  something was sent: $a, then $b"; fi
./gluur-peep $A api POST /api/update/look '{"on":true}'; says 2 'look: no list of updates'; b=$(sent)
if [ "$a" != "$b" ]; then echo "ok    when it is on, it asks: $a, then $b"; else echo "FAIL  it did not ask"; fi
./gluur-peep $A api POST /api/update/look '{"on":false}'; sleep 2; a=$(sent); sleep 10; b=$(sent)
if [ "$a" = "$b" ]; then echo "ok    off again, nothing is sent"; else echo "FAIL  something was sent: $a, then $b"; fi
kill $P; wait $P; cat up.txt; ls -ln card card-versions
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
timeout 800 "$M/usr/bin/qemu-system-$ARCH" $MACHINE -m 640 -smp 1 -nographic -no-reboot -nic none \
    -kernel "$KERNEL" -initrd "$W/disk.gz" -append "console=ttyS0 quiet panic=-1" </dev/null | tr -d '\r' | tee "out/root-$ARCH.txt"
grep -q '^== end' "out/root-$ARCH.txt" && ! grep -q '^FAIL' "out/root-$ARCH.txt"
