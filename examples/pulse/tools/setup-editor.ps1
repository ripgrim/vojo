# Build the project-local VS Code extension on Windows x64.
$ErrorActionPreference = 'Stop'
$editor = Join-Path (Split-Path $PSScriptRoot -Parent) '.editor'
New-Item -ItemType Directory -Force $editor | Out-Null

function Get-PinnedFile($url, $file, $sha256) {
    curl.exe -fsSL --retry 3 $url -o $file
    if ($LASTEXITCODE -or (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash -ne $sha256) {
        throw "Could not verify $url"
    }
}

function Expand-Source($name, $rev, $sha256) {
    Get-PinnedFile "https://codeload.github.com/luau-xml/$name/zip/$rev" "$name.zip" $sha256
    New-Item -ItemType Directory $name | Out-Null
    tar.exe -xf "$name.zip" -C $name --strip-components 1
    if ($LASTEXITCODE) { throw "Could not extract $name" }
}

# Keep npm's nested paths short and apply the patch outside the Vojo checkout.
$work = New-Item -ItemType Directory (Join-Path ([IO.Path]::GetTempPath()) ("pulse-" + [guid]::NewGuid().ToString("N")))
Push-Location $work.FullName
try {
    Expand-Source luaux dad67d6c88f53d958a5043fcd9a61c0b82021527 c63bb5bb253bc1e3650eb29b458b6d337614af9bea8e8a4d8ebeb00569a5f6b4
    Expand-Source lsp 39de92fb2940c6e0d8f6a287458ec86f6aca8fbc a5bdfc05ebb45d54558dbf7f07503a61b912819a8bcfc4d0fb2424497af4ae8d
    Get-PinnedFile 'https://github.com/JohnnyMorganz/luau-lsp/releases/download/1.69.0/luau-lsp-win64.zip' server.zip faea1b177f4761e4c34e0dab72009a2fdd00f21d61f3f7b7c1fe1ac3f38a05d2
    tar.exe -xf server.zip luau-lsp.exe
    if ($LASTEXITCODE) { throw 'Could not extract luau-lsp' }
    $base = 'https://raw.githubusercontent.com/JohnnyMorganz/luau-lsp/1.69.0'
    Get-PinnedFile "$base/scripts/globalTypes.d.luau" globals.luau 7db9cd4fe55a4d26f3f7d5a39b6279a376f95a6c055c71d5591c26a1d525aaf2
    $types = [IO.File]::ReadAllText("$work\globals.luau").Replace("`tNunito: EnumFont", "`tNunito: EnumFont`n`tMono: EnumFont")
    [IO.File]::WriteAllText("$editor\globals.d.luau", $types)
    Copy-Item luau-lsp.exe $editor -Force

    Set-Location lsp
    git apply --no-index "$PSScriptRoot\luaux-lsp.patch"
    if ($LASTEXITCODE) { throw 'Could not apply the Windows editor patch' }
    $kiln = "$PSScriptRoot\..\..\..\kiln\src"
    Copy-Item "$kiln\syntax.rs", "$kiln\declarations.rs" server/src
    cargo +1.99.1 test --release --locked --lib
    if ($LASTEXITCODE) { throw 'LuauX editor tests failed' }
    cargo +1.99.1 build --release --locked --target-dir target
    if ($LASTEXITCODE) { throw 'Could not build luaux-lsp' }
    New-Item -ItemType Directory editors/vscode/server -Force | Out-Null
    Copy-Item target/release/luaux-lsp.exe editors/vscode/server
    Set-Location editors/vscode
    Get-PinnedFile "$base/editors/code/syntaxes/Luau.tmLanguage.json" syntaxes/Luau.tmLanguage.json c27185ecedc996dd31b811ecef7d0c52905f094ff8c4d1220120832ed2d3263a
    Copy-Item "$PSScriptRoot\..\THIRD-PARTY.txt" LICENSE
    npm.cmd ci --ignore-scripts --no-audit
    if ($LASTEXITCODE) { throw 'Could not install extension dependencies' }
    npm.cmd run compile
    if ($LASTEXITCODE) { throw 'Could not compile the extension' }
    npm.cmd run package -- win32-x64
    if ($LASTEXITCODE) { throw 'Could not package the extension' }
    Copy-Item luaux-lsp-win32-x64-0.2.6.vsix $editor -Force
} finally {
    Pop-Location
    Remove-Item -LiteralPath $work.FullName -Recurse -Force
}
