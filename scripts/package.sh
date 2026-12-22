#!/bin/bash
# Build the macOS arm64 release archive: dist/vojo-<version>-macos-arm64.zip
# plus dist/SHA256SUMS. Mirrors package.ps1. Requires cargo-bundle-licenses.
set -euo pipefail
repo=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$repo"
target=aarch64-apple-darwin
[ "$(uname -s)-$(uname -m)" = Darwin-arm64 ] || { echo "package.sh builds on macOS arm64 only" >&2; exit 1; }
package_version=$(cargo metadata --locked --no-deps --format-version 1 |
    python3 -I -c 'import json,sys; print(next(p["version"] for p in json.load(sys.stdin)["packages"] if p["name"]=="vojo"))')
version=${1:-$package_version}
[ "$version" = "$package_version" ] || { echo "Tag and Cargo.toml versions disagree" >&2; exit 1; }
name="vojo-$version-macos-arm64"
dist="$repo/dist"
stage="$dist/$name"
[ ! -e "$stage" ] || { echo "Package directory already exists: $stage" >&2; exit 1; }
mkdir -p "$stage"
# The host build is aarch64-apple-darwin, so this reuses the binary that
# cargo test --release already built instead of compiling a second copy.
cargo build --release --locked
cargo build --manifest-path kiln/Cargo.toml --release --locked --target-dir target
for tool in vojo kiln; do
    cp "target/release/$tool" "$stage/$tool"
    codesign --force --sign - "$stage/$tool"
    codesign --verify --strict "$stage/$tool"
    [ "$("$stage/$tool" --version)" = "$tool $version" ] || { echo "$tool version mismatch" >&2; exit 1; }
done
cp LICENSE THIRD-PARTY-NOTICES native-build-macos-arm64.json "$stage/"
cp -R licenses "$stage/licenses"
python3 -I scripts/release-licenses.py "$target" "$stage/RUST-LICENSES.json"
(cd "$stage" && zip -qrX "$dist/$name.zip" .)
(cd "$dist" && shasum -a 256 "$name.zip" > SHA256SUMS)
echo "$dist/$name.zip"
