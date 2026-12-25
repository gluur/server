#!/bin/sh
# Runs the whole server on a board, as root, for a test from another computer. Nothing else may use the video hardware.
# Usage: sh card-live.sh [seconds] [pictures/s] [kbit/s] [board]
# Works in its own folder only, next to the program `gluur`, and ends by itself. The result is in live-<pictures/s>.txt.
# Then, on a PC:  gluur-watch <address of the board>:8443 <setup code> <pictures/s> 10
here=$(cd "$(dirname "$0")" && pwd) || exit 1
seconds=${1:-90}
fps=${2:-30}
kbps=${3:-3000}
board=${4:-nanokvm-pcie}
cd "$here" || exit 1
state="$here/live-state"
log="$here/live-server.log"
# From an earlier run of this script. Each run begins with a server that is not set up.
rm -rf "$state"
mkdir -p "$state" || exit 1

roles() {
    for p in /proc/[0-9]*; do
        case "$({ tr '\0' ' ' <"$p/cmdline"; } 2>/dev/null)" in
        "$here/gluur role "*) echo "${p#/proc/}" ;;
        esac
    done
}
# For each role: its name, memory, and the processor time it used so far in hundredths of a second.
usage() {
    for p in $(roles); do
        name=$({ tr '\0' ' ' <"/proc/$p/cmdline"; } 2>/dev/null | sed "s|^$here/gluur role ||; s/ .*//")
        memory=$(awk '/^RssAnon/ { print $2 }' "/proc/$p/status" 2>/dev/null)
        time=$(sed 's/.*) //' "/proc/$p/stat" 2>/dev/null | awk '{ print $12 + $13 }')
        [ -n "$name" ] && echo "$name ${memory:-0} ${time:-0}"
    done
}
all_time() { awk '/^cpu / { s = 0; for (i = 2; i <= 9; i++) s += $i; print s, $5 + $6 }' /proc/stat; }

test_all() {
    echo "info  $(./gluur --version), board $board, $fps pictures/s, $kbps kbit/s, $seconds s"
    ./gluur run --board "$board" --state "$state" --listen 0.0.0.0:8443 --fps "$fps" --kbps "$kbps" >"$log" 2>&1 &
    pid=$!
    trap 'kill $pid 2>/dev/null' INT TERM HUP
    tries=0
    while ! grep -q '^Setup code' "$log" && [ $tries -lt 20 ]; do sleep 1; tries=$((tries + 1)); done
    if grep '^Setup code' "$log"; then
        echo "ok    the server runs after $tries s; watch it now on port 8443"
    else
        echo "FAIL  the server does not run"
    fi
    left=$seconds
    before=$(usage); all=$(all_time)
    while [ "$left" -gt 0 ] && kill -0 $pid 2>/dev/null; do
        sleep 5
        left=$((left - 5))
        now=$(usage); all_now=$(all_time)
        # Used by each role and by everything together in these seconds.
        { echo "$before" | sed 's/^/a /'; echo "$now" | sed 's/^/b /'; echo "t $all $all_now"; } | awk '
            $1 == "a" { old[$2] = $4 }
            $1 == "b" { new[$2] = $4; memory[$2] = $3 }
            $1 == "t" { total = $4 - $2; if (total < 1) total = 1; busy = total - ($5 - $3) }
            END {
                line = sprintf("info  processor %3d%%", 100 * busy / total)
                for (r in new) line = line sprintf("  %s %d%% %d kB", r, 100 * (new[r] - old[r]) / total, memory[r])
                print line
            }'
        before=$now; all=$all_now
    done
    if kill -0 $pid 2>/dev/null; then echo "ok    the server still runs"; else echo "FAIL  the server ended early"; fi
    kill $pid 2>/dev/null
    wait $pid 2>/dev/null
    tries=0
    while [ -n "$(roles)" ] && [ $tries -lt 10 ]; do sleep 1; tries=$((tries + 1)); done
    if [ -z "$(roles)" ]; then echo "ok    all roles ended after $tries s"; else echo "FAIL  still there: $(roles)"; fi
    if grep -q 'ended (' "$log"; then echo "FAIL  a role ended during the test"; else echo "ok    no role ended during the test"; fi
    if [ -r /proc/cvitek/vb ]; then
        if grep -q 'not inited' /proc/cvitek/vb; then echo "ok    all video memory is free again"; else echo "FAIL  video memory is still in use"; fi
    fi
    sed 's/^/log   /' "$log"
    rm -rf "$state"
}
test_all 2>&1 | tee "live-$fps.txt"
