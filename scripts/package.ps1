#requires -Version 7.0
param([string]$Version)
$ErrorActionPreference = 'Stop'
$repo = Split-Path $PSScriptRoot -Parent
Push-Location $repo
try {
    $metadata = cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json
    if ($LASTEXITCODE) { throw 'Cargo metadata failed' }
    $package = $metadata.packages | Where-Object name -eq 'vojo'
    if (!$Version) { $Version = $package.version }
    if ($Version -ne $package.version) { throw 'Tag and Cargo.toml versions disagree' }
    $name = "vojo-$Version-windows-x86_64"
    $dist = Join-Path $repo 'dist'
    $stage = Join-Path $dist $name
    if (Test-Path -LiteralPath $stage) { throw "Package directory already exists: $stage" }
    New-Item -ItemType Directory -Force $stage | Out-Null
    cargo build --release --locked
    if ($LASTEXITCODE) { throw 'Vojo build failed' }
    cargo build --manifest-path kiln/Cargo.toml --release --locked --target-dir $metadata.target_directory
    if ($LASTEXITCODE) { throw 'Kiln build failed' }
    foreach ($tool in 'vojo','kiln') {
        $exe = Join-Path $metadata.target_directory "release/$tool.exe"
        if ((& $exe --version) -ne "$tool $Version") { throw "$tool version does not match $Version" }
        Copy-Item -LiteralPath $exe -Destination $stage
    }
    Copy-Item -LiteralPath 'LICENSE','THIRD-PARTY-NOTICES','native-build.json' -Destination $stage
    Copy-Item -LiteralPath 'licenses' -Destination $stage -Recurse
    python -I scripts/release-licenses.py x86_64-pc-windows-msvc (Join-Path $stage 'RUST-LICENSES.json')
    if ($LASTEXITCODE) { throw 'Dependency license bundling failed' }
    $zip = Join-Path $dist "$name.zip"
    Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $zip
    "$((Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash.ToLowerInvariant())  $name.zip" | Set-Content -LiteralPath (Join-Path $dist 'SHA256SUMS') -Encoding ascii
    Write-Output $zip
} finally { Pop-Location }
