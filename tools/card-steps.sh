#!/bin/sh
# One new thing at a time, to find out what stops a board. As root, in a folder on the SD card with `gluur` and `card-live.sh`.
# Nothing else may use the video hardware. Usage: sh card-steps.sh <step>
#
#   1    attempts only, no video hardware (b1 to b7 do one group each: files, network, processes, kernel, devices, works, user)
#   2    capture and encoder: stop, reset, destroy, create, 50 times on one open encoder device; all rights stay
#   3a   capture only, no encoder: 50 orderly ends, each after a complete picture        3b   the same with 50 times SIGKILL
#   4a   3a while another process holds the capture device  4b   3b with that
#   5    capture stays; SIGKILL to the process with the encoder, then a new encoder, three times
#   6a   LAST, may hang the board on purpose: capture ends 0 to 40 ms after its start, 22 times, otherwise in order
#   6b   LAST, may hang the board on purpose: the same with the order of 5e71264, the capture device not closed last
#
#   a    server with the simulated board: users, folders and filters, no video hardware
#   e1   crypto engine: a new file for each viewer (as in card test 3)
#   e2   the same file for one viewer after another
#   e3   ten files open, two viewers at once, a third in place of the first
#   e4   e2 and e3 with all rights given up
#   c1   video as in the card tests 1 to 3: the encoder's device is closed with the encoder, all rights stay
#   c2   c1, but the counters in /proc/cvitek/vi_dbg are opened once and read only after the start
#   d1   c2, but the encoder's device is open from the start; one encoder only          d2  with a second encoder
#   d3   d2, but the device stays open until the process ends, also while the memory pools go away
#   f1   d2 with the own user     f2  and the own folder            f3  and the filter: as the server does it
#
# Each step is in steps.txt, on the disk, before it is done, and in the kernel log in short. The output is also in result-<step>.txt.
# A step ends by itself. Do not stop it with Ctrl-C: that would kill the video role while it has an encoder.
here=$(cd "$(dirname "$0")" && pwd) || exit 1
cd "$here" || exit 1
step=$1
board=${BOARD:-nanokvm-pcie}
state=$here/steps-state
steps=$here/steps.txt
# When the connection breaks, the step must still come to its normal end.
trap '' HUP PIPE

mark() {
    echo "$(cut -d' ' -f1 /proc/uptime) script: $1" >>"$steps"
    sync
    { echo "<5>gluur script: $1" >/dev/kmsg; } 2>/dev/null
    echo "step  script: $1"
}
attempts() { ./gluur test-roles --board "$board" --state "$state" --steps "$steps" --only "$1"; }
video() { ./gluur test-video 5 --board "$board" --state "$state" --steps "$steps" --trial "$step"; }
crypto() { ./gluur test-crypto "$1" --board "$board" --state "$state" --steps "$steps"; }
capture() { ./gluur test-capture "$1" --board "$board" --state "$state" --steps "$steps"; }
work() {
    case $step in
    1) ./gluur test-roles --board "$board" --state "$state" --steps "$steps" ;;
    3a) capture orderly ;;
    3b) capture killed ;;
    4a) capture held-orderly ;;
    4b) capture held-killed ;;
    5) capture encoder-killed ;;
    6a) capture early ;;
    6b) capture hasty ;;
    a) STEPS=$steps BOARD=sim sh card-live.sh 10 30 ;;
    b1) attempts files ;;
    b2) attempts network ;;
    b3) attempts processes ;;
    b4) attempts kernel ;;
    b5) attempts devices ;;
    b6) attempts works ;;
    b7) attempts user ;;
    2 | c1 | c2 | d1 | d2 | d3 | f1 | f2 | f3) video ;;
    e1) crypto new ;;
    e2) crypto reuse ;;
    e3) crypto together ;;
    e4) crypto confined ;;
    esac
}
case $step in
[125] | [346][ab] | a | b[1-7] | c[12] | d[123] | e[1-4] | f[123]) ;;
*)
    sed -n '2,/^here=/s/^# \{0,1\}//p' "$here/${0##*/}"
    exit 2
    ;;
esac
rm -rf "$state"
mkdir -p "$state" || exit 1
{
    mark "BEGIN $step, $(./gluur --version), board $board"
    work
    mark "END $step, exit code $?"
    dmesg 2>/dev/null | grep -ciE 'oops|BUG:|call trace' | sed 's/^/info  kernel errors since the start: /'
} 2>&1 | tee "result-$step.txt"
rm -rf "$state"
sync
