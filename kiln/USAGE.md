# Kiln

Kiln compiles a script-only Vortex project. Vojo starts the sibling executable when the selected root contains `kiln.toml`. Plain Vojo projects have no compiler dependency.

Use Rustup and a native build toolchain on Windows x64 or macOS arm64. Run `./scripts/setup-native.ps1` in PowerShell on Windows with 7-Zip installed, or `./scripts/setup-native.sh` on macOS. From the repository root, build both executables side by side in `target/release`.

```powershell
cargo build --locked --release
cargo build --manifest-path kiln/Cargo.toml --locked --release --target-dir target
```

Kiln is built separately from the standard Vojo release archives. Use the two binaries from this checkout together. See [Pulse](../examples/pulse/DEVELOPMENT.md) for a complete React Lua project.

A minimal project has `name = "Demo"` in `kiln.toml` and a file like `src/ReplicatedStorage/Config.luau`. With the binaries on PATH, run these commands in the project.

- `kiln` writes `dist/Demo.dev.vrtx`. Open this version for live editing.
- `vojo start .` previews changes and watches the sources. Stop with `vojo stop`.
- `kiln --release` writes `dist/Demo.vrtx` with compact dependencies and stronger compression.

Use the same service folders and script suffixes as Vojo under `src`. A folder's `init.luau` or `init.luaux` defines its parent script. LuauX reads factory settings and input filters from `luaux.toml`. To keep the editor's `sourcemap.json` up to date, set `sourcemap = true` at the top of `kiln.toml`. The LuauX language server manages its own generated documents.

## Optional packages

```toml
name = "Demo"

[bundle]
directory = "node_modules"
target = "ReplicatedStorage/Packages"

[bundle.entries]
Widget = "@pkg/widget"
```

Entries point to a package with a Luau `main` in `package.json` or a file relative to the bundle directory. Kiln follows static `require("…")` calls and direct siblings like `require(script.Parent.Util)`. Each reachable module has one lazy loader shared across entries. Dynamic imports and nested installations with multiple versions of the same package are outside this resolver.

Set `types` to a project-relative editor stub for the package root. If the runtime needs adapters, set `compat` to a local Luau module and list its `globals` and `services`. The adapters and dependencies belong to the project.

Studio changes to generated scripts become reviewable conflicts. Edit the original source and choose local. Other Studio objects stay in the open place. Standalone builds contain the scripted tree only.

## Checks

```powershell
pwsh -File scripts/test-kiln.ps1
```
