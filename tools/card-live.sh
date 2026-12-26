#!/bin/sh
# Runs the whole server on a board, as root, for a test from another computer. Nothing else may use the video hardware.
#
#   sh card-live.sh [seconds] [pictures/s] [kbit/s] [on|off]     one server; the last one is the crypto engine
#   sh card-live.sh load                                         one server after another, each with more to send
#   sh card-live.sh load short                                   three of them: 10000 kbit/s, with and without the crypto engine and groups
#   sh card-live.sh load60                                       the same at 60 pictures/s, for one viewer
#   sh card-live.sh starts [how many]                            ten servers one after another, for one viewer each
#   sh card-live.sh viewers                                      one server for five minutes, for many viewers one after another
#   sh card-live.sh choices                                      one server for at most five minutes, where a viewer can choose the quality
#   sh card-live.sh poor                                         one server for at most five minutes; also a screen that does not change needs much
#   sh card-live.sh roles                                        what the roles can and cannot do, and the video hardware; no PC needed
#
# Then on a PC, with the code that this prints:
#   ./gluur-peep <address>:8443 <setup code> <pictures/s> 10
#   ./gluur-peep <address>:8443 <setup code> 30 8 load 9
#   ./gluur-peep <address>:8443 <setup code> 60 8 load 2 1      for load60
#   ./gluur-peep <address>:8443 <setup code> 30 5 load 10 1     for starts
#   ./gluur-peep <address>:8443 <setup code> viewers 50 [busy]  for viewers
#   ./gluur-peep <address>:8443 <setup code> choices            for choices, then stop the server with a signal
#   ./gluur-peep <address>:8443 <setup code> moving <name>      for choices too, with a picture that moves; <name> says what
#   ./gluur-peep <address>:8443 <setup code> poor               for poor, or for choices with a picture that moves
#
# It never makes a USB device, and the server gets no lines for the power buttons.
#
# Set FILTER=off if the kernel cannot filter system calls. Set BOARD for another board than nanokvm-pcie. Works in its own folder only, next to the program `gluur`, and ends by itself.
here=$(cd "$(dirname "$0")" && pwd) || exit 1
board=${BOARD:-nanokvm-pcie}
filter=${FILTER:-on}
cd "$here" || exit 1
state="$here/live-state"
log="$here/live-server.log"
# From an earlier run of this script. Each test begins with a server that is not set up.
rm -rf "$state"
mkdir -p "$state" || exit 1

roles() {
    for p in /proc/[0-9]*; do
        case "$({ tr '\0' ' ' <"$p/cmdline"; } 2>/dev/null)" in
        "$here/gluur role "*) echo "${p#/proc/}" ;;
        esac
    done
}
# Everything together: all time and idle time. Then for each role: its name, memory, and the time it used. In hundredths of a second.
usage() {
    awk '/^cpu / { s = 0; for (i = 2; i <= 9; i++) s += $i; print "all", s, $5 + $6 }' /proc/stat
    for p in $(roles); do
        name=$({ tr '\0' ' ' <"/proc/$p/cmdline"; } 2>/dev/null | sed "s|^$here/gluur role ||; s/ .*//")
        memory=$(awk '/^RssAnon/ { print $2 }' "/proc/$p/status" 2>/dev/null)
        time=$(sed 's/.*) //' "/proc/$p/stat" 2>/dev/null | awk '{ print $12 + $13 }')
        [ -n "$name" ] && echo "$name ${memory:-0} ${time:-0}"
    done
}
# What was used between two results of `usage`.
compare() {
    { echo "$1" | sed 's/^/a /'; echo "$2" | sed 's/^/b /'; } | awk -v phase="$3" '
        $1 == "a" && $2 == "all" { total = -$3; idle = -$4; next }
        $1 == "b" && $2 == "all" { total += $3; idle += $4; next }
        $1 == "a" { old[$2] = $4 }
        $1 == "b" { new[$2] = $4; memory[$2] = $3 }
        END {
            if (total < 1) total = 1
            line = sprintf("info  %s, %.1f s: processor %.1f%%", phase, total / 100, 100 * (total - idle) / total)
            for (r in new) line = line sprintf("  %s %.1f%% %d kB", r, 100 * (new[r] - old[r]) / total, memory[r])
            print line
        }'
}
# Whether the roles that run now have the rights they should have. In ( ), so that its variables stay its own.
rights() (
    count=0
    for pid in $(roles); do
        count=$((count + 1))
        role=$({ tr '\0' ' ' <"/proc/$pid/cmdline"; } 2>/dev/null | sed "s|^$here/gluur role ||; s/ .*//")
        case $role in web) id=8101; root=$state/web ;; video) id=8102; root=$state/video ;; drive) id=8104; root=$state/drive ;; net) id=8105; root=/ ;; *) id=8103; root=$state/nothing ;; esac
        case "$board $role" in "sim video" | "sim input" | "sim drive") root=/ ;; esac
        [ "$filter" = on ] && mode=2 || mode=0
        is=$(awk '
            $1 == "Uid:" || $1 == "Gid:" { printf "%s %s %s %s %s ", $1, $2, $3, $4, $5 }
            $1 == "Groups:" { printf "groups %d ", NF - 1 }
            $1 == "CapPrm:" || $1 == "CapEff:" { printf "%s %s ", $1, $2 }
            $1 == "NoNewPrivs:" || $1 == "Seccomp:" { printf "%s %s ", $1, $2 }' "/proc/$pid/status")
        no=0000000000000000
        # This one may change the network, and nothing else.
        [ "$role" = net ] && no=0000000000003400
        want="Uid: $id $id $id $id Gid: $id $id $id $id groups 0 CapPrm: $no CapEff: $no NoNewPrivs: 1 Seccomp: $mode "
        if [ "$is" = "$want" ]; then echo "ok    $role runs as $id, with rights $no, filter $filter"; else echo "FAIL  $role: $is, and not $want"; fi
        if [ "$(readlink "/proc/$pid/root")" = "$root" ]; then echo "ok    $role sees only $root"; else echo "FAIL  $role sees $(readlink "/proc/$pid/root")"; fi
    done
    # On a real board the net role runs only with --network on, and this script does not say that.
    [ "$board" = sim ] && wanted=5 || wanted=4
    [ $count = $wanted ] || echo "FAIL  $count roles run, and not $wanted"
)
# The simulated board has its own. Otherwise a folder that is not there, so that nothing touches the lines.
[ "$board" = sim ] && lines= || lines="--buttons-at $here/no-lines"
# A role that hangs in a driver does not end, also when it is killed. Then only a restart of the device helps.
stuck() {
    for p in $(roles); do
        [ "$(awk '$1 == "State:" { print $2 }' "/proc/$p/status")" = D ] || continue
        sleep 3
        [ "$(awk '$1 == "State:" { print $2 }' "/proc/$p/status" 2>/dev/null)" = D ] && echo "$p"
    done
}
watching() { sed -n 's/^web: \([0-9]*\) watching$/\1/p' "$log"; }

# serve <name> <seconds at most> <options of the server>. With the name "live" it does not end before the time is over.
serve() {
    name=$1
    left=$2
    shift 2
    echo "info  $name: $*"
    # shellcheck disable=SC2086
    # Now, and not a moment later by the server in the background: otherwise the lines of the last server count for this one.
    : >"$log"
    ./gluur run --board "$board" --state "$state" --listen 0.0.0.0:8443 $lines --filter "$filter" ${STEPS:+--steps "$STEPS"} "$@" >"$log" 2>&1 &
    pid=$!
    tries=0
    while ! grep -q '^web: listening' "$log" && [ $tries -lt 20 ]; do sleep 1; tries=$((tries + 1)); done
    # It comes from another process, a moment later. There is none if an earlier server of this test was set up already.
    code=0
    while ! grep -q '^Setup code' "$log" && [ ! -e "$state/web/auth.toml" ] && [ $code -lt 10 ]; do sleep 1; code=$((code + 1)); done
    grep '^Setup code' "$log"
    if [ $tries -lt 20 ]; then echo "ok    $name: the server runs after $tries s"; else echo "FAIL  $name: the server does not run"; left=0; fi
    [ $tries -lt 20 ] && sleep 2 && rights
    phases=""
    before=$(usage)
    while [ "$left" -gt 0 ] && [ ! -e "$stop" ] && kill -0 $pid 2>/dev/null; do
        sleep 1
        left=$((left - 1))
        now=$(watching | tr '\n' ' ')
        if [ "$now" != "$phases" ]; then
            after=$(usage)
            count=${phases:-0}; count=${count% }
            compare "$before" "$after" "$name, ${count##* } watching"
            before=$after
            phases=$now
            # The three of a load test were there, and are gone.
            case "$name: $now" in live*) ;; *": "*"$last "*"0 ") left=0 ;; esac
        fi
    done
    count=${phases:-0}; count=${count% }
    compare "$before" "$(usage)" "$name, ${count##* } watching"
    if kill -0 $pid 2>/dev/null; then echo "ok    $name: the server still runs"; else echo "FAIL  $name: the server ended early"; fi
    kill $pid 2>/dev/null
    wait $pid 2>/dev/null
    tries=0
    while [ -n "$(roles)" ] && [ $tries -lt 10 ]; do sleep 1; tries=$((tries + 1)); done
    if [ -z "$(roles)" ]; then echo "ok    $name: all roles ended after $tries s"; else echo "FAIL  $name: still there: $(roles)"; fi
    if [ -n "$(stuck)" ]; then echo "FAIL  $name: a role hangs in a driver. Restart the device; no more tests until then"; hangs=yes; fi
    if grep -q 'role ended (' "$log"; then echo "FAIL  $name: a role ended during the test"; fi
    if [ -r /proc/cvitek/vb ] && ! grep -q 'not inited' /proc/cvitek/vb; then echo "FAIL  $name: video memory is still in use"; fi
    sed "s/^/log   $name: /" "$log"
    [ -z "$hangs" ] || exit 1
    [ ! -e "$stop" ] || { echo "info  ended by a signal"; exit 1; }
}
# A signal ends the test in order: the server first, and then the checks as always. Only `viewers`, `choices` and `poor` have no time of their own, so for these it is
# the usual end. The shell hears a signal only while it waits, so the tests run in the background and look for this file.
stop="$here/live-stop"
rm -f "$stop"
trap ': >"$stop"' INT TERM HUP
all() {
    cat live-version.txt
    "$@"
}

last=3
test_live() {
    serve live "$1" --fps "$2" --kbps "$3" --engine "$4"
}
# Each picture is complete, so that also a screen that does not change needs the whole bit rate.
test_load() {
    run=0
    [ "$1" = short ] && rates=10000 || rates="5000 10000 20000"
    for kbps in $rates; do
        for how in "off off" "on off" "on on"; do
            run=$((run + 1))
            serve "run $run" 90 --fps 30 --kbps $kbps --complete-every 1 --engine "${how% *}" --groups "${how#* }"
            # So that the PC sees that this one is gone.
            sleep 4
        done
    done
}
test_load60() {
    last=1
    run=0
    # A quarter of the pictures is complete: with all of them the lowest rate that the encoder can reach is too high.
    for kbps in 5000 10000; do
        run=$((run + 1))
        serve "run $run" 90 --fps 60 --kbps $kbps --complete-every 4
        sleep 4
    done
}
test_starts() {
    last=1
    run=0
    while [ $run -lt "${1:-10}" ]; do
        run=$((run + 1))
        serve "run $run" 60 --fps 30
        sleep 4
    done
}
test_viewers() {
    serve "live viewers" 300 --fps 30
}
test_choices() {
    serve "live choices" 300
}
# A quarter of the pictures is complete, and those are large on every screen.
test_poor() {
    serve "live poor" 300 --fps 30 --kbps 3000 --complete-every 4
}
test_roles() {
    ./gluur test-roles --board "$board" --state "$state" --filter "$filter"
    rm -rf "$state"
    ./gluur test-video 10 --board "$board" --state "$state" --filter "$filter"
}
echo "info  $(./gluur --version), board $board" >live-version.txt
case "$1" in load | load60 | starts | viewers | choices | poor | roles)
    all "test_$1" "$2" 2>&1 | tee "live-$1.txt" &
    ;;
*)
    fps=${2:-30}
    engine=${4:-on}
    all test_live "${1:-90}" "$fps" "${3:-3000}" "$engine" 2>&1 | tee "live-$fps-$engine.txt" &
    ;;
esac
while kill -0 $! 2>/dev/null; do wait $!; done
rm -rf "$state" live-version.txt "$stop"
