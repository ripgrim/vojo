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
    $executable = Join-Path $metadata.target_directory 'release/vojo.exe'
    Copy-Item -LiteralPath $executable,'LICENSE','THIRD-PARTY-NOTICES','native-build.json' -Destination $stage
    Copy-Item -LiteralPath 'licenses' -Destination $stage -Recurse
    cargo bundle-licenses --format json --output (Join-Path $stage 'RUST-LICENSES.json')
    if ($LASTEXITCODE) { throw 'Dependency license bundling failed' }
    $licenses = Get-Content -LiteralPath (Join-Path $stage 'RUST-LICENSES.json') -Raw | ConvertFrom-Json
    if (@($licenses.third_party_libraries).Count -eq 0) { throw 'No dependency notices generated' }
    $graph = cargo metadata --locked --filter-platform x86_64-pc-windows-msvc --format-version 1 | ConvertFrom-Json
    if ($LASTEXITCODE) { throw 'Platform dependency resolution failed' }
    $nodes = @{}
    foreach ($node in $graph.resolve.nodes) { $nodes[$node.id] = $node }
    $seen = [Collections.Generic.HashSet[string]]::new()
    $pending = [Collections.Generic.Stack[string]]::new()
    $pending.Push($graph.resolve.root)
    while ($pending.Count) {
        $id = $pending.Pop()
        if (!$seen.Add($id)) { continue }
        foreach ($dep in $nodes[$id].deps) {
            if (@($dep.dep_kinds | Where-Object { $_.kind -ne 'dev' }).Count) { $pending.Push($dep.pkg) }
        }
    }
    $included = [Collections.Generic.HashSet[string]]::new()
    foreach ($dep in $graph.packages) { if ($seen.Contains($dep.id)) { [void]$included.Add("$($dep.name)@$($dep.version)") } }
    $licenses.third_party_libraries = @($licenses.third_party_libraries | Where-Object { $included.Contains("$($_.package_name)@$($_.package_version)") })
    foreach ($dep in $licenses.third_party_libraries) {
        # The pinned iced-x86 crate omits its license file from the crate archive.
        if ($dep.package_name -eq 'iced-x86' -and $dep.package_version -eq '1.21.0') {
            $dep.licenses = @([pscustomobject]@{ license = 'MIT'; text = (Get-Content -LiteralPath 'licenses/iced-x86-MIT.txt' -Raw) })
        }
        if ($dep.package_name -eq 'yaxpeax-arm' -and $dep.package_version -eq '0.5.0') {
            $dep.licenses = @([pscustomobject]@{ license = '0BSD'; text = (Get-Content -LiteralPath 'licenses/yaxpeax-arm-0BSD.txt' -Raw) })
        }
        if (!@($dep.licenses | Where-Object { $_.text -and $_.text -notmatch 'NOT FOUND' }).Count) { throw "Missing license text: $($dep.package_name)" }
    }
    $licenses | ConvertTo-Json -Depth 100 | Set-Content -LiteralPath (Join-Path $stage 'RUST-LICENSES.json') -Encoding utf8NoBOM
    & (Join-Path $stage 'vojo.exe') --version
    if ($LASTEXITCODE) { throw 'Packaged executable failed' }
    $zip = Join-Path $dist "$name.zip"
    Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $zip
    "$((Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash.ToLowerInvariant())  $name.zip" | Set-Content -LiteralPath (Join-Path $dist 'SHA256SUMS') -Encoding ascii
    Write-Output $zip
} finally { Pop-Location }
