Run `vojo update` and restart your Vojo servers and MCP clients. Windows ships first. The Apple silicon archive appears here after its build and installation checks pass. If the Mac archive is missing, wait for it before updating.

## First install

- **Windows x64** `vojo-{version}-windows-x86_64.zip`. Extract the ZIP, run `.\vojo.exe install`, then open a new terminal and run `vojo`.
- **macOS (Apple silicon)** `vojo-{version}-macos-arm64.zip`. Extract the ZIP and run `./vojo install` from that folder. It installs to `~/.local/share/vojo` and links `~/.local/bin/vojo`. Then open a new terminal and run `vojo`. If macOS blocks a browser download, first run `xattr -d com.apple.quarantine vojo`.

`SHA256SUMS` lists checksums for available archives. `vojo update` downloads the archive for its own platform and checks its SHA-256.

Vojo automatically discovers native bindings and verifies compatible Studio builds in disposable projects before connecting. Verification includes script and object edits, recovery save/reopen, and temporary session cleanup. Results are cached per Studio build and verifier revision. Vojo refuses unverified changes.

The Windows x64 and macOS arm64 bindings target Vortex Studio 0.11.1. Each installation must pass verification before Vojo connects.
