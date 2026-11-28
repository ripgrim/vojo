#requires -Version 7.0
param([Parameter(Mandatory)][string]$Archive, [switch]$TestInstall)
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
    if ($TestInstall) {
        $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
        $oldUserPath = $key.GetValue('Path', $null, [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
        $oldKind = if ($null -ne $oldUserPath) { $key.GetValueKind('Path') } else { $null }
        try {
            & $exe install
            if ($LASTEXITCODE) { throw 'Native install failed' }
            $installed = Join-Path $env:LOCALAPPDATA 'Programs\Vojo'
            $pathOnce = $key.GetValue('Path', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
            if ($installed -notin $pathOnce.Split(';')) { throw 'Install did not add user PATH' }
            & $exe install
            if ($LASTEXITCODE) { throw 'Repeated install failed' }
            if ($key.GetValue('Path', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames) -ne $pathOnce) { throw 'Repeated install changed PATH' }
            $env:PATH = "$installed;$savedPath"
            if ((Get-Command vojo.exe).Source -ne (Join-Path $installed 'vojo.exe')) { throw 'Installed command is not discoverable' }
            vojo.exe --version
            if ($LASTEXITCODE) { throw 'Installed executable failed' }
            Write-Output 'User PATH install and repeated install passed.'
        } finally {
            if ($null -eq $oldUserPath) { $key.DeleteValue('Path', $false) }
            else { $key.SetValue('Path', $oldUserPath, $oldKind) }
            $key.Dispose()
        }
    }
} finally {
    $env:PATH = $savedPath
    $env:LOCALAPPDATA = $savedLocal
}
