$ErrorActionPreference = 'Stop'
$repo = Split-Path $PSScriptRoot -Parent
$native = Join-Path $repo '.native'
$version = '17.11.0'
$sha256 = '4fddcb3b191394d4ed7b9bbda805fc2e13bf40ab6f86ea6d92fb1328606772b3'
New-Item -ItemType Directory -Force $native | Out-Null
$archive = Join-Path $native 'devkit.tar.xz'
if (!(Test-Path -LiteralPath $archive)) {
    Invoke-WebRequest "https://github.com/frida/frida/releases/download/$version/frida-core-devkit-$version-windows-x86_64.tar.xz" -OutFile $archive
}
if ((Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash.ToLowerInvariant() -ne $sha256) { throw 'Frida devkit checksum mismatch' }
$sevenZip = Join-Path $env:ProgramFiles '7-Zip\7z.exe'
if (!(Test-Path -LiteralPath $sevenZip)) { throw 'Install 7-Zip to extract the Frida development kit' }
& $sevenZip x $archive "-o$native" -y | Out-Null
if ($LASTEXITCODE) { throw 'XZ extraction failed' }
& $sevenZip x (Join-Path $native 'devkit.tar') "-o$native" -y | Out-Null
if ($LASTEXITCODE) { throw 'TAR extraction failed' }
Write-Output "Frida Core $version ready"
