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
    $version = (& $exe --version) -replace '^vojo ', ''
    if ($LASTEXITCODE -or !$version) { throw 'Standalone executable failed' }
    $kiln = Join-Path $bin 'kiln.exe'
    if ((& $kiln --version) -ne "kiln $version") { throw 'Wrong packaged Kiln version' }
    $selection = Join-Path $testRoot 'Door.vrtx'
    & $kiln (Join-Path $PSScriptRoot '../kiln/tests/Garage.rbxmx') --select Garage/Door -o $selection
    if ($LASTEXITCODE -or (Get-Content -LiteralPath $selection -AsByteStream -TotalCount 5) -join ',' -ne '86,82,84,88,10') {
        throw 'Packaged Kiln failed to convert the Roblox model to VRTX v10'
    }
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
            if ((Get-Command kiln.exe).Source -ne (Join-Path $installed 'kiln.exe')) { throw 'Installed Kiln is not discoverable' }
            if ((kiln.exe --version) -ne "kiln $version") { throw 'Wrong installed Kiln version' }
            $src = Join-Path $project 'src/ReplicatedStorage'
            New-Item -ItemType Directory -Force $src | Out-Null
            Set-Content -LiteralPath (Join-Path $project 'kiln.toml') -Value 'name = "Smoke"'
            Set-Content -LiteralPath (Join-Path $src 'Config.luau') -Value 'return {}'
            kiln.exe $project
            if ($LASTEXITCODE -or !(Test-Path (Join-Path $project 'dist/Smoke.dev.vrtx'))) { throw 'Installed Kiln build failed' }
            Write-Output 'Vojo and Kiln PATH install, repeated install and build passed.'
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
