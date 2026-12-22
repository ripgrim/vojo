#requires -Version 7.0
$ErrorActionPreference = 'Stop'
Push-Location (Split-Path $PSScriptRoot -Parent)
try {
    $crate = 'kiln/Cargo.toml'
    cargo fmt --manifest-path $crate --check
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
    cargo clippy --manifest-path $crate --locked --target-dir target --all-targets -- -D warnings
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
    cargo test --manifest-path $crate --locked --release --target-dir target
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
    $binary = if ($IsWindows) { 'kiln.exe' } else { 'kiln' }
    $env:KILN_TEST_BIN = (Resolve-Path "target/release/$binary").Path
    cargo test --locked --release --bin vojo kiln_watch -- --ignored
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
} finally {
    Pop-Location
}
