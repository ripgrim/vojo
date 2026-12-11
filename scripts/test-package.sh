#!/bin/bash
# Smoke-test a macOS release archive: standalone start/status/stop with a
# minimal PATH, then (with --test-install) install into a temporary HOME.
set -euo pipefail
archive=${1:?usage: test-package.sh <archive.zip> [--test-install]}
test_install=${2:-}
root=$(mktemp -d "${TMPDIR:-/tmp}/vojo-package-XXXXXX")
pid=
# On any failure, stop the server this test started before deleting its files.
cleanup() {
    if [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null; then
        "$exe" stop --root "$root/project" >/dev/null 2>&1 || kill "$pid" 2>/dev/null || true
        for _ in $(seq 1 50); do kill -0 "$pid" 2>/dev/null || break; sleep 0.1; done
        kill -9 "$pid" 2>/dev/null || true
    fi
    rm -rf "$root"
}
trap cleanup EXIT
exe="$root/bin/vojo"
mkdir -p "$root/bin" "$root/project" "$root/home"
unzip -q "$archive" -d "$root/bin"
export HOME="$root/home"
export PATH=/usr/bin:/bin:/usr/sbin:/sbin
"$exe" --version
started=$("$exe" serve --root "$root/project" --background)
pid=$(printf '%s' "$started" | /usr/bin/python3 -I -c 'import json,sys; print(json.load(sys.stdin)["pid"])')
status=$("$exe" status --root "$root/project")
printf '%s' "$status" | /usr/bin/python3 -I -c 'import json,sys; sys.exit(1 if json.load(sys.stdin)["connected"] else 0)' ||
    { echo "Packaged server status failed" >&2; exit 1; }
"$exe" stop --root "$root/project"
for _ in $(seq 1 100); do kill -0 "$pid" 2>/dev/null || break; sleep 0.1; done
! kill -0 "$pid" 2>/dev/null || { echo "Packaged server did not exit after stop" >&2; exit 1; }
echo "Standalone package passed with only system directories on PATH."
if [ "$test_install" = "--test-install" ]; then
    "$exe" install
    "$exe" install
    link="$HOME/.local/bin/vojo"
    [ "$(readlink "$link")" = "$HOME/.local/share/vojo/vojo" ] || { echo "Install did not link $link" >&2; exit 1; }
    PATH="$HOME/.local/bin:$PATH" vojo --version
    echo "User install and repeated install passed."
fi
