#!/bin/sh
# Download, verify and extract the pinned Frida Core devkit for macOS arm64.
# The version and SHA-256 come from native-build-macos-arm64.json.
set -eu
repo=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
manifest="$repo/native-build-macos-arm64.json"
native="$repo/.native"
field() {
    sed -n "s/^[[:space:]]*\"$1\":[[:space:]]*\"\([^\"]*\)\".*/\1/p" "$manifest"
}
version=$(field frida_version)
asset=$(field frida_devkit)
sha256=$(field frida_devkit_sha256)
[ -n "$version" ] && [ -n "$asset" ] && [ ${#sha256} -eq 64 ] || {
    echo "Invalid $manifest" >&2
    exit 1
}
case "$(uname -s)-$(uname -m)" in
    Darwin-arm64) ;;
    *) echo "setup-native.sh supports macOS arm64 only; use setup-native.ps1 on Windows" >&2; exit 1 ;;
esac
mkdir -p "$native"
archive="$native/$asset"
if [ ! -f "$archive" ]; then
    curl --proto '=https' --tlsv1.2 -fsSL -o "$archive.partial" \
        "https://github.com/frida/frida/releases/download/$version/$asset"
    mv "$archive.partial" "$archive"
fi
actual=$(shasum -a 256 "$archive" | cut -d ' ' -f 1)
if [ "$actual" != "$sha256" ]; then
    rm -f "$archive"
    echo "Frida devkit checksum mismatch (got $actual)" >&2
    exit 1
fi
tar -xJf "$archive" -C "$native" libfrida-core.a frida-core.h
echo "Frida Core $version ready"
