## Get started

1. Download the ZIP for your computer below and extract it.
   - **Windows:** `vojo-{version}-windows-x86_64.zip`
   - **Mac (Apple silicon):** `vojo-{version}-macos-arm64.zip`
2. Open your game in Vortex Studio.
3. Open Vojo.
   - **Windows:** double-click `vojo.exe`.
   - **Mac:** right-click `vojo` and choose **Open**. macOS asks the first time because Vojo isn't from the App Store.
4. Follow the prompts. Most of them only need Enter.

On a Mac, macOS asks for your password each time Vojo starts syncing. The window says a script started by "vojo" wants administrator access; click **Allow Access**. macOS only lets an administrator connect one app to another, and Vojo uses that access only to connect to Studio.

Vojo installs itself, then connects to Studio and keeps your scripts in sync. After that, open it from the Start menu on Windows, or type "Vojo" in Spotlight on a Mac. Open it again any time to check on sync or stop it.

The first time Vojo sees a Studio version, it runs a safety check that takes a few minutes. Extra Studio windows may open and close during the check.

**Autocomplete:** install the luau-lsp extension in your editor. While Vojo syncs, it keeps `sourcemap.json` in your scripts folder up to date, so the editor knows your game's parts, services and modules.

**Claude Code:** if Claude Code is installed, Vojo offers to connect it the first time.

## Updating

Vojo checks for updates once a day and asks before installing one. Vojo and Kiln update together.

Coming from 0.9.0 or earlier? Run `vojo update` once this time. Coming from 0.8.0 or earlier, run it twice: the first run replaces the old updater and the second installs Kiln. After that, updates are automatic.

Windows ships first. The Apple silicon archive appears here after its build and installation checks pass. If the Mac archive is missing, wait for it before updating.

## Details

Vojo and Kiln ship together. Plain Luau projects only start Vojo.

`SHA256SUMS` lists checksums for available archives. Updates download the archive for their own platform and check its SHA-256.

Vojo automatically discovers native bindings and verifies compatible Studio builds in disposable projects before connecting. Verification includes script and object edits, recovery save/reopen, and temporary session cleanup. Results are cached per Studio build and verifier revision. Vojo refuses unverified changes.

The Windows x64 and macOS arm64 bindings target Vortex Studio 0.11.1. Each installation must pass verification before Vojo connects.
