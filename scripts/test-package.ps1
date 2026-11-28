#requires -Version 7.0
param([Parameter(Mandatory)][string]$Archive)
$ErrorActionPreference = 'Stop'
$testRoot = Join-Path ([IO.Path]::GetTempPath()) ('vojo-package-' + [guid]::NewGuid().ToString('N'))
$bin = Join-Path $testRoot 'bin'
$project = Join-Path $testRoot 'project'
New-Item -ItemType Directory -Force $bin,$project | Out-Null
Expand-Archive -LiteralPath $Archive -DestinationPath $bin
$exe = Join-Path $bin 'vojo.exe'
$savedPath = $env:PATH
$savedLocal = $env:LOCALAPPDATA
$env:LOCALAPPDATA = Join-Path $testRoot 'appdata'
$env:PATH = "$env:SystemRoot\System32;$env:SystemRoot"
try {
    & $exe --version
    if ($LASTEXITCODE) { throw 'Standalone executable failed' }
    $started = & $exe serve --root $project --background | ConvertFrom-Json
    if ($LASTEXITCODE) { throw 'Packaged server failed to start' }
    $status = & $exe status --root $project | ConvertFrom-Json
    if ($LASTEXITCODE -or $status.connected) { throw 'Packaged server status failed' }
    & $exe stop --root $project
    if ($LASTEXITCODE) { throw 'Packaged server failed to stop' }
    $process = Get-Process -Id $started.pid -ErrorAction SilentlyContinue
    if ($process -and !$process.WaitForExit(10000)) { throw 'Packaged server did not exit after stop' }
    Write-Output 'Standalone package passed with only Windows system directories on PATH.'
} finally {
    $env:PATH = $savedPath
    $env:LOCALAPPDATA = $savedLocal
}
