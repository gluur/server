#!/bin/sh
# For RUSTC_WRAPPER: the messages of a program name files of the build, and nobody needs to know where they were. The last one that fits counts.
exec "$@" --remap-path-prefix="$HOME=/build" --remap-path-prefix="$CARGO_HOME=/cargo" --remap-path-prefix="$GLUUR_SOURCE=/gluur"
