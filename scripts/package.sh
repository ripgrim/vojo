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
cp target/release/vojo "$stage/vojo"
# The arm64 kernel only runs signed code; re-apply an ad-hoc signature after strip.
codesign --force --sign - "$stage/vojo"
codesign --verify --strict "$stage/vojo"
cp LICENSE THIRD-PARTY-NOTICES native-build-macos-arm64.json "$stage/"
cp -R licenses "$stage/licenses"
cargo bundle-licenses --format json --output "$stage/RUST-LICENSES.json"
graph=$(mktemp)
trap 'rm -f "$graph"' EXIT
cargo metadata --locked --filter-platform "$target" --format-version 1 > "$graph"
# Keep notices only for crates linked into this platform's binary.
python3 -I - "$graph" "$stage/RUST-LICENSES.json" licenses/iced-x86-MIT.txt licenses/objc2-MIT.txt licenses/yaxpeax-arm-0BSD.txt <<'PY'
import json, sys
graph = json.load(open(sys.argv[1]))
path = sys.argv[2]
licenses = json.load(open(path))
nodes = {n["id"]: n for n in graph["resolve"]["nodes"]}
seen, pending = set(), [graph["resolve"]["root"]]
while pending:
    node = pending.pop()
    if node in seen:
        continue
    seen.add(node)
    for dep in nodes[node]["deps"]:
        if any(k["kind"] != "dev" for k in dep["dep_kinds"]):
            pending.append(dep["pkg"])
included = {f'{p["name"]}@{p["version"]}' for p in graph["packages"] if p["id"] in seen}
libraries = [d for d in licenses["third_party_libraries"]
             if f'{d["package_name"]}@{d["package_version"]}' in included]
if not libraries:
    sys.exit("No dependency notices generated")
for dep in libraries:
    # The pinned iced-x86 crate omits its license file from the crate archive.
    if dep["package_name"] == "iced-x86" and dep["package_version"] == "1.21.0":
        dep["licenses"] = [{"license": "MIT", "text": open(sys.argv[3]).read()}]
    if dep["package_name"] == "yaxpeax-arm" and dep["package_version"] == "0.5.0":
        dep["licenses"] = [{"license": "0BSD", "text": open(sys.argv[5]).read()}]
    # The pinned objc2 crates (macOS only) also omit their license files.
    if dep["package_name"] in ("objc2-core-foundation", "objc2-io-kit") and dep["package_version"] == "0.3.2":
        dep["licenses"] = [{"license": "MIT", "text": open(sys.argv[4]).read()}]
    if not any(l.get("text") and "NOT FOUND" not in l["text"] for l in dep["licenses"]):
        sys.exit(f'Missing license text: {dep["package_name"]}')
licenses["third_party_libraries"] = libraries
json.dump(licenses, open(path, "w"), indent=2)
PY
"$stage/vojo" --version
(cd "$stage" && zip -qrX "$dist/$name.zip" .)
(cd "$dist" && shasum -a 256 "$name.zip" > SHA256SUMS)
echo "$dist/$name.zip"
