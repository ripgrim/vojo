#!/bin/sh
# The Rust probe owns its fixture, both Studio processes and session copies.
# It exercises sync, conflicts, native instance operations, recovery and reopen.
set -eu
repo=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
studio=${STUDIO_EXE:-"/Applications/Vortex Studio.app/Contents/MacOS/VortexStudio"}
session=${STUDIO_SESSION:-"$HOME/Library/Application Support/VortexStudio/session.json"}
vojo=${VOJO_EXE:-"$repo/target/release/vojo"}
[ "$(uname -s)-$(uname -m)" = Darwin-arm64 ] || exit 1
[ -x "$vojo" ] || { echo "Build Vojo with cargo build --release --locked first" >&2; exit 1; }
exec "$vojo" probe-studio "$studio" --session "$session" "$@"
