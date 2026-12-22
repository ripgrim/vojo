param([switch] $Prepare)
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$vsix = "$root\.editor\luaux-lsp-win32-x64-0.2.6.vsix"
if (!(Test-Path -LiteralPath $vsix)) {
    & "$PSScriptRoot\setup-editor.ps1"
}
$cli = @("--user-data-dir", "$root\.editor\profile", "--extensions-dir", "$root\.editor\extensions")
$installed = & code.cmd @cli --list-extensions --show-versions
if ($LASTEXITCODE) { throw "Failed to query VS Code extensions" }
if ($installed -notcontains "pulse-local.luaux-lsp@0.2.6") {
    & code.cmd @cli --install-extension $vsix
    if ($LASTEXITCODE) { throw "Failed to install the local LuauX extension" }
}
$workspace = @{
    folders = @(@{path = "."})
    settings = @{
        "luaux.plugin.enabled" = $false
        "luaux.luauLsp.path" = "$root\.editor\luau-lsp.exe"
        "luau-lsp.types.roblox" = $false
        "luau-lsp.types.definitionFiles" = @("$root\.editor\globals.d.luau")
        "luau-lsp.sourcemap.enabled" = $true
        "luau-lsp.sourcemap.autogenerate" = $false
        "luau-lsp.fflags.sync" = $false
        "extensions.autoUpdate" = $false
        "files.exclude" = @{
            ".compiled" = $true
            ".editor" = $true
            ".vojo" = $true
            "node_modules" = $true
        }
    }
}
$file = "$root\Pulse.code-workspace"
[IO.File]::WriteAllText($file, ($workspace | ConvertTo-Json -Depth 6))
if (!$Prepare) {
    & code.cmd @cli --new-window $file "$root\src\ReplicatedStorage\App.luaux"
}
