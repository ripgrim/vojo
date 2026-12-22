# Pulse

Pulse is a React Lua example built with Kiln. Watch the pads light up, then repeat the pattern. The sequence grows from three to eight steps. Best score lasts for the current play session.

## Edit on Windows

Build [Vojo and Kiln](../../kiln/USAGE.md) first and install Node.js 24.2 or newer. From the repository root in PowerShell, run the following commands.

```powershell
$env:Path = "$(Resolve-Path target\release);$env:Path"
Set-Location examples\pulse
npm ci --ignore-scripts
kiln
kiln --release
```

- Open `dist/Pulse.vrtx` in Vortex Studio and press Play.
- Open `dist/Pulse.dev.vrtx` in a dedicated Studio window, stop Play and run `vojo start .`. Review the preview. Use `vojo stop` when finished. Live sync requires a verified Studio build.
- Edit `src` locally. Kiln builds in memory during sync. Fix syntax errors and save again to resume. Studio edits to generated scripts appear as conflicts.
- Run `kiln --release` to regenerate `dist/Pulse.vrtx`. Both place files contain scripts only. Save any other Studio scene changes separately.
- Run `npm test` after a release build to play through the packed game in the test host. Install the [Luau CLI](https://github.com/luau-lang/luau/releases/tag/0.739) on PATH.

## Optional editor on Windows x64

Run `npm run editor` with VS Code (`code.cmd`), Git, Rustup, and the Rust toolchain from the repository on PATH. The first run downloads checksum-pinned sources, the Luau grammar, type definitions and Luau LSP. It builds a patched LuauX extension and installs it into an isolated VS Code profile under `.editor`. Delete that directory to rebuild. Kiln refreshes `sourcemap.json` for the language server.

## Write components

Edit `src/ReplicatedStorage/App.luaux` and `Pad.luaux`. A sibling component can import React through `script.Parent.Packages`. Save this as `src/ReplicatedStorage/Counter.luaux`, import it in App with `const Counter = require(script.Parent.Counter)` and insert `<Counter initial={0} />` in the tree.

```luau
--!strict
const React = require(script.Parent.Packages).React

const Counter = (props: {initial: number}) => {
    const { initial } = props
    const [count, setCount] = React.useState(initial)
    return (
        <TextButton Size={UDim2.fromOffset(160, 48)}
            Activated={() => setCount(previous => previous + 1)}>
            Clicks {count}
        </TextButton>
    )
}

return Counter
```

Use [const and let](../../kiln/USAGE.md#declarations) for fixed and mutable bindings. Use [Kiln arrows](../../kiln/USAGE.md#arrow-functions) for callbacks and components. A brace body like `() => { active = false }` runs statements.

LuauX compiles typed Luau with JSX markup into ordinary Luau before Studio runs it. Raw TypeScript, browser DOM elements, CSS and in-Studio JSX editing are outside this workflow. The bundled type definitions include Roblox APIs that Vortex may lack. Use Vortex-supported properties. The App shows how to spread a Vortex-specific Font property.

`src/StarterPlayerScripts/Main.client.luaux` mounts ReactRoblox on a dedicated ScreenGui. `Game.luau` owns the transitions. `tools/Compat.luau` supplies the React dependencies with the subset of missing sandbox APIs needed here. It does not enable network requests or access to debug internals.
