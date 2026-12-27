#!/bin/bash
# build-arm.sh [keys]: the programs for ARM, small enough for the disk. With `keys` also the one for tests of updates.
set -e
J=~/nk/jetkvm; cd "$(dirname "$0")/../.." && . tools/arm/env.sh
export CARGO_PROFILE_DEV_OPT_LEVEL=2 CARGO_PROFILE_DEV_STRIP=true
nice cargo build -q --offline --locked -j ${JOBS:-6} --target $ARM -p gluur -p gluur-client
mkdir -p $J/out; cp $CARGO_TARGET_DIR/$ARM/debug/{gluur,gluur-peep} $J/out/
[ "$1" = keys ] || exit 0
nice cargo build -q --offline --locked -j ${JOBS:-6} --target $ARM -p gluur --features gluur/test-keys
cp $CARGO_TARGET_DIR/$ARM/debug/gluur $J/out/gluur-test
