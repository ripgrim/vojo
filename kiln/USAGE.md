# Kiln

Kiln builds Vortex script projects and converts Roblox parts into Studio selections. Vojo starts the sibling executable when the selected root contains `kiln.toml`. Plain Vojo projects have no compiler dependency.

Install the [Vojo release](https://github.com/ripgrim/vojo/releases/latest) for your platform. Starting with 0.9.0, `vojo install` and `vojo update` include Kiln. When upgrading from 0.8.0 or earlier, run `vojo update` twice this one time. The first run replaces the old updater and the second installs Kiln. Verify that `vojo --version` and `kiln --version` match.

## Bring parts from Roblox into Vortex

1. In Roblox Studio, select the part or model and use **Save to File** to save a `Door.rbxm` or `Door.rbxmx` file.
2. Open a terminal in the folder where you saved it and run `kiln Door.rbxm`.
3. In Vortex Studio, import `Door.vrtx` into your project. Look under `Workspace`. Studio may move the selection to the camera, preserving relative positions.

A place export works too. Pick a unique name or a slash-separated path to extract just one branch.

```powershell
kiln "My Game.rbxlx" --select "Workspace/Garage/Door" -o Door.vrtx
kiln "My Game.rbxl" --select Garage -o Garage.vrtx
```

With no selection, Kiln converts the place's Workspace or all roots of a model. The input stays untouched. Output defaults to a sibling `.vrtx` file. Pass `--force` to overwrite it. A custom `.rblx` filename still contains VRTX v10 data and may be ignored by Studio. Use `.vrtx` for import.

Kiln carries over folders, models, primitive shapes, spawn locations, sizes, world transforms, colors, transparency, anchoring, collision flags, surfaces, basic attributes and attached point and spot lights. It reports material approximations and skipped classes. Check cylinder orientation in Studio. Scripts, constraints, terrain, decals and external assets do not transfer. MeshParts and unions are skipped unless you pass `--bounds` for oriented box placeholders. Parts with a child SpecialMesh retain the underlying primitive.

Conversion runs offline. No Kiln project or running Studio session is required.

## Building from source

Use Rustup and a native build toolchain on Windows x64 or macOS arm64. Run `./scripts/setup-native.ps1` in PowerShell on Windows with 7-Zip installed, or `./scripts/setup-native.sh` on macOS. From the repository root, build both executables side by side in `target/release`.

```powershell
cargo build --locked --release
cargo build --manifest-path kiln/Cargo.toml --locked --release --target-dir target
```

## Usage

See [Pulse](../examples/pulse/DEVELOPMENT.md) for a complete React Lua project.

A minimal project has `name = "Demo"` in `kiln.toml` and a file like `src/ReplicatedStorage/Config.luau`. With the binaries on PATH, run these commands in the project.

- `kiln` writes `dist/Demo.dev.vrtx`. Open this version for live editing.
- `vojo start .` previews changes and watches the sources. Stop with `vojo stop`.
- `kiln --release` writes `dist/Demo.vrtx` with compact dependencies and stronger compression.

Use the same service folders and script suffixes as Vojo under `src`. A folder's `init.luau` or `init.luaux` defines its parent script. LuauX reads factory settings and input filters from `luaux.toml`. To keep the editor's `sourcemap.json` up to date, set `sourcemap = true` at the top of `kiln.toml`. The LuauX language server manages its own generated documents.

## Declarations

In `.luaux`, use `const` for a binding with an initial value and `let` when the binding can change. Both compile to Luau `local`. Existing `local` declarations still work.

```luau
const React = require(script.Parent.Packages).React
const Counter = () => {
    const [count, setCount] = React.useState(0)
    return <TextButton Text={tostring(count)} Activated={() => setCount(count + 1)} />
}

let selected: number
selected = 1
selected += 1
return Counter
```

Kiln rejects assignments to a `const` binding, including inside callbacks. Fields and elements of a table can still change. A nested declaration or parameter can shadow an outer binding. The same rules work with named functions such as `const function Counter() ... end`.

Use flat brackets with `const` or `let` to bind multiple return values. Kiln emits `local count, setCount = React.useState(0)` directly. Skip a value with `const [, dispatch] = React.useReducer(reducer, initial)`. For a Luau array, unpack it explicitly with `let [first, second] = table.unpack(items)`.

Use braces for named fields from a table or component props. A colon renames a field. Kiln evaluates the initializer once and reads fields in order. Missing fields follow Luau indexing rules. Patterns are flat and support trailing commas.

```luau
const { name, price } = item
const { equipped: remove, onPress } = props
let { x, y } = getPosition()
x += 1
```

## Arrow functions

Kiln accepts arrows in `.luaux` files with either backend. Parameters use Luau types. A single untyped name can omit parentheses.

```luau
const double = (n: number) => n * 2
const makeItem = name => ({ name = name })
const Reset = (props: {onReset: () -> ()}) => (
    <TextButton Text="Reset" Activated={() => props.onReset()} />
)
const save = () => {
    const item = makeItem("New")
    store(item)
    return item
}
```

Expression bodies return their result, including multiple return values. Braces enclose Luau statements and require an explicit `return` for a result. To return a table directly, wrap it in parentheses as in `makeItem`. Use `->` for Luau function types and `=>` for function values. Arrows become ordinary Luau closures at build time.

The project-local Pulse editor uses the same arrow compiler. Re-run `npm run editor` to load the updated extension. Standalone upstream LuauX tools do not include this Kiln extension. Plain `.luau` and `.lua` files pass through unchanged.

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
