#!/bin/sh
# Runs the whole server on a board, as root, for a test from another computer. Nothing else may use the video hardware.
#
#   sh card-live.sh [seconds] [pictures/s] [kbit/s] [on|off]     one server; the last one is the crypto engine
#   sh card-live.sh load                                         one server after another, each with more to send
#
# Then on a PC, with the code that this prints:
#   ./gluur-watch <address>:8443 <setup code> <pictures/s> 10
#   ./gluur-watch <address>:8443 <setup code> 30 8 load 9
#
# Set BOARD for another board than nanokvm-pcie. Works in its own folder only, next to the program `gluur`, and ends by itself.
here=$(cd "$(dirname "$0")" && pwd) || exit 1
board=${BOARD:-nanokvm-pcie}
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
watching() { sed -n 's/^web: \([0-9]*\) watching$/\1/p' "$log"; }

# serve <name> <seconds at most> <options of the server>. With the name "live" it does not end before the time is over.
serve() {
    name=$1
    left=$2
    shift 2
    echo "info  $name: $*"
    ./gluur run --board "$board" --state "$state" --listen 0.0.0.0:8443 "$@" >"$log" 2>&1 &
    pid=$!
    tries=0
    while ! grep -q '^web: listening' "$log" && [ $tries -lt 20 ]; do sleep 1; tries=$((tries + 1)); done
    grep '^Setup code' "$log"
    if [ $tries -lt 20 ]; then echo "ok    $name: the server runs after $tries s"; else echo "FAIL  $name: the server does not run"; left=0; fi
    phases=""
    before=$(usage)
    while [ "$left" -gt 0 ] && kill -0 $pid 2>/dev/null; do
        sleep 1
        left=$((left - 1))
        now=$(watching | tr '\n' ' ')
        if [ "$now" != "$phases" ]; then
            after=$(usage)
            count=${phases% }
            compare "$before" "$after" "$name, ${count##* } watching"
            before=$after
            phases=$now
            # The three of a load test were there, and are gone.
            case "$name: $now" in live*) ;; *": "*"3 "*"0 ") left=0 ;; esac
        fi
    done
    count=${phases% }
    compare "$before" "$(usage)" "$name, ${count##* } watching"
    if kill -0 $pid 2>/dev/null; then echo "ok    $name: the server still runs"; else echo "FAIL  $name: the server ended early"; fi
    kill $pid 2>/dev/null
    wait $pid 2>/dev/null
    tries=0
    while [ -n "$(roles)" ] && [ $tries -lt 10 ]; do sleep 1; tries=$((tries + 1)); done
    if [ -z "$(roles)" ]; then echo "ok    $name: all roles ended after $tries s"; else echo "FAIL  $name: still there: $(roles)"; fi
    if grep -q 'role ended (' "$log"; then echo "FAIL  $name: a role ended during the test"; fi
    if [ -r /proc/cvitek/vb ] && ! grep -q 'not inited' /proc/cvitek/vb; then echo "FAIL  $name: video memory is still in use"; fi
    sed "s/^/log   $name: /" "$log"
}
trap 'kill $pid 2>/dev/null; exit 1' INT TERM HUP

test_live() {
    serve live "$1" --fps "$2" --kbps "$3" --engine "$4"
}
# Each picture is complete, so that also a screen that does not change needs the whole bit rate.
test_load() {
    run=0
    for kbps in 5000 10000 20000; do
        for how in "off off" "on off" "on on"; do
            run=$((run + 1))
            serve "run $run" 90 --fps 30 --kbps $kbps --complete-every 1 --engine "${how% *}" --groups "${how#* }"
            # So that the PC sees that this one is gone.
            sleep 4
        done
    done
}
echo "info  $(./gluur --version), board $board" >live-version.txt
if [ "$1" = load ]; then
    { cat live-version.txt; test_load; } 2>&1 | tee live-load.txt
else
    fps=${2:-30}
    engine=${4:-on}
    { cat live-version.txt; test_live "${1:-90}" "$fps" "${3:-3000}" "$engine"; } 2>&1 | tee "live-$fps-$engine.txt"
fi
rm -rf "$state" live-version.txt
