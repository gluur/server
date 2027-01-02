#!/bin/sh
# For RUSTC_WRAPPER: the messages of a program name files of the build, and nobody needs to know where they were. The last one that fits counts.
# GLUUR_SCCACHE: the cache of tools/env.sh, or nothing.
exec ${GLUUR_SCCACHE:+"$GLUUR_SCCACHE"} "$@" --remap-path-prefix="$HOME=/build" --remap-path-prefix="$CARGO_HOME=/cargo" --remap-path-prefix="$GLUUR_SOURCE=/gluur"
