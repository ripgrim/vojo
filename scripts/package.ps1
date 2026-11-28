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
    Copy-Item -LiteralPath 'target/release/vojo.exe','LICENSE','THIRD-PARTY-NOTICES','native-build.json' -Destination $stage
    Copy-Item -LiteralPath 'licenses' -Destination $stage -Recurse
    cargo bundle-licenses --format json --output (Join-Path $stage 'RUST-LICENSES.json')
    if ($LASTEXITCODE) { throw 'Dependency license bundling failed' }
    $licenses = Get-Content -LiteralPath (Join-Path $stage 'RUST-LICENSES.json') -Raw | ConvertFrom-Json
    if (@($licenses.third_party_libraries).Count -eq 0) { throw 'No dependency notices generated' }
    & (Join-Path $stage 'vojo.exe') --version
    if ($LASTEXITCODE) { throw 'Packaged executable failed' }
    $zip = Join-Path $dist "$name.zip"
    Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $zip
    "$((Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash.ToLowerInvariant())  $name.zip" | Set-Content -LiteralPath (Join-Path $dist 'SHA256SUMS') -Encoding ascii
    Write-Output $zip
} finally { Pop-Location }
