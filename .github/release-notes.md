## Convert Roblox parts with Kiln

Save a selection from Roblox Studio as `Door.rbxm` or `Door.rbxmx`. Run Kiln in the folder where you saved the file, then import `Door.vrtx` into Vortex Studio.

```sh
kiln Door.rbxm
```

To extract a single part or model from a place, use its full path.

```sh
kiln "My Game.rbxlx" --select "Workspace/Garage/Door" -o Door.vrtx
```

Kiln reads XML and binary models and places offline. Scripts, constraints, terrain and external assets stay out of the selection. Use `--bounds` for mesh and union placeholders. [Conversion guide](https://github.com/ripgrim/vojo/blob/v{version}/kiln/USAGE.md#bring-parts-from-roblox-into-vortex)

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

Run `vojo update` once from 0.9.0 or newer. From 0.8.0 or earlier, run it twice this one time. The first run replaces the old updater and the second installs Kiln.

Windows ships first. The Apple silicon archive appears here after its build and installation checks pass. If the Mac archive is missing, wait for it before updating.

## Details

Vojo and Kiln ship together. Plain Luau projects only start Vojo.

`SHA256SUMS` lists checksums for available archives. Updates download the archive for their own platform and check its SHA-256.

Vojo automatically discovers native bindings and verifies compatible Studio builds in disposable projects before connecting. Verification includes script and object edits, recovery save/reopen, and temporary session cleanup. Results are cached per Studio build and verifier revision. Vojo refuses unverified changes.

The Windows x64 and macOS arm64 bindings target Vortex Studio 0.11.1. Each installation must pass verification before Vojo connects.
