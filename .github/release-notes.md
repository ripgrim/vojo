Two builds are attached. Download the one for your computer:

- **Windows x64**: `vojo-{version}-windows-x86_64.zip`. Extract the ZIP, run `.\vojo.exe install`, then open a new terminal and run `vojo`.
- **macOS (Apple silicon)**: `vojo-{version}-macos-arm64.zip`. Extract the ZIP and run `./vojo install` from that folder. It installs to `~/.local/share/vojo` and links `~/.local/bin/vojo`. Then open a new terminal and run `vojo`. If macOS blocks a browser download, first run `xattr -d com.apple.quarantine vojo`.

`SHA256SUMS` lists both archives. `vojo update` downloads the archive for its own platform and checks its SHA-256.

Vojo automatically discovers native bindings and verifies compatible Studio builds in disposable projects before connecting. Verification includes script and object edits, recovery save/reopen, and temporary session cleanup. Results are cached per Studio build and verifier revision; unverified changes are refused.

Windows is tested with Studio 0.10.1. **macOS is a preview:** the macOS build installs, updates, and runs the local server and MCP, but it refuses to connect to Studio until Studio 0.11.1 for macOS passes verification.
