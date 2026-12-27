#!/bin/bash
# split-test.sh PARTS CRATE...: the library tests of each crate on ARM, optimised but with all checks, in PARTS processes per crate.
J=~/nk/jetkvm; cd "$(dirname "$0")/../.." && . tools/arm/env.sh
export CARGO_PROFILE_TEST_OPT_LEVEL=2 CARGO_PROFILE_DEV_OPT_LEVEL=2
N=$1; shift; Q=~/nk/qemu-riscv64/root/usr/bin/qemu-arm; L=~/nk/jetkvm/logs; mkdir -p $L
a=(); for c; do a+=(-p gluur-$c); done
nice cargo test --offline --locked -j 5 --target $ARM "${a[@]}" --lib --no-run 2>&1 | grep -E "^error|Executable|Finished" > $L/build.txt
for c; do
  t=$(grep -o "(/.*/gluur_$c-[0-9a-f]*)" $L/build.txt | tr -d "()"); [ -n "$t" ] || { echo "$c not built"; cat $L/build.txt; continue; }
  $Q $t --list 2>/dev/null | sed -n "s/: test$//p" > $L/$c.list
  for i in $(seq 0 $((N-1))); do
    awk -v n=$N -v i=$i "NR%n==i" $L/$c.list > $L/$c.$i.names
    (cd crates/gluur-$c && nice timeout 280 $Q $t --exact $(cat $L/$c.$i.names) --test-threads=1 > $L/$c.$i.log 2>&1; echo "$c part $i exit $?: $(grep "test result" $L/$c.$i.log)") &
  done
done; wait
grep -h -E "FAILED|panicked" $L/*.log; wc -l $L/*.list
