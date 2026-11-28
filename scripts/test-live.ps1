param([Parameter(Mandatory)][string]$Root, [ValidateSet('Sync','Instances','Reopen')][string]$Phase = 'Sync', [string]$Exe = (Join-Path (Split-Path $PSScriptRoot -Parent) 'target\debug\vojo.exe'))
$ErrorActionPreference = 'Stop'
$Root = (Resolve-Path -LiteralPath $Root).Path
if (!(Test-Path -LiteralPath (Join-Path $Root '.vojo-disposable'))) { throw 'Live tests require a disposable root marked .vojo-disposable' }
function Call([string]$Tool, [hashtable]$Data = @{}) {
    $result = & $Exe call $Tool --root $Root --args ($Data | ConvertTo-Json -Depth 40 -Compress)
    if ($LASTEXITCODE) { throw "Tool failed: $Tool" }
    return $result | ConvertFrom-Json -AsHashtable
}
function Check([bool]$Condition,[string]$Message) { if (!$Condition) { throw $Message } }
function Wait-For([scriptblock]$Check) { for ($n=0;$n -lt 50;$n++) { if (& $Check) { return }; Start-Sleep -Milliseconds 200 }; throw 'Live state did not converge' }
function Typed([string]$Type,[array]$Values) { return @{type=$Type;value=$Values} }
if ($Phase -eq 'Sync') {
    $plan = Call two_way_preview
    $run = Call two_way_start @{plan_id=$plan.plan_id;watch=$true}
    Check ($run.errors.Count -eq 0) 'Initial sync failed'
    $file = Join-Path $Root 'ReplicatedStorage\RootProbe.luau'
    [IO.File]::WriteAllText($file,"-- Vojo local update`r`nreturn {rust = true}`r`n",[Text.UTF8Encoding]::new($false))
    $script = (Call studio_list_scripts).scripts | Where-Object path -eq 'ReplicatedStorage/RootProbe'
    Wait-For { (Call studio_read_script @{script_id=$script.id}).source -eq [IO.File]::ReadAllText($file) }
    $read = Call studio_read_script @{script_id=$script.id}
    Call studio_write_script @{script_id=$script.id;expected_sha256=$read.sha256;source="-- Vojo Studio update`nreturn {studio = true}`n"} | Out-Null
    Wait-For { [IO.File]::ReadAllText($file).Contains('studio = true') }
    $local = Join-Path $Root 'ServerScriptService\VojoLocal.server.luau'
    [IO.File]::WriteAllText($local,'-- Created on disk',[Text.UTF8Encoding]::new($false))
    Wait-For { @((Call studio_list_scripts).scripts | Where-Object path -eq 'ServerScriptService/VojoLocal').Count -eq 1 }
    Call studio_create_script @{path='ReplicatedStorage/VojoRemote';class_name='ModuleScript';source='return "Created in Studio"'} | Out-Null
    Wait-For { Test-Path -LiteralPath (Join-Path $Root 'ReplicatedStorage\VojoRemote.luau') }
    Call two_way_stop | Out-Null
    [IO.File]::WriteAllText($file,'-- local conflict',[Text.UTF8Encoding]::new($false))
    $read=Call studio_read_script @{script_id=$script.id}
    Call studio_write_script @{script_id=$script.id;expected_sha256=$read.sha256;source='-- studio conflict'} | Out-Null
    $conflict=Call two_way_conflicts @{path='ReplicatedStorage/RootProbe'}
    Check ($conflict.kind -eq 'both_changed') 'Both-sided edit was not a conflict'
    Call two_way_resolve @{path=$conflict.path;conflict_id=$conflict.conflict_id;choice='merged';source="-- Vojo saved proof`nreturn {merged = true}`n"} | Out-Null
    Check ([IO.File]::ReadAllText($file).Contains('merged = true')) 'Resolution did not reach disk'
    Write-Output 'Verified: local push, Studio pull, creation on both sides, conflict preservation, merged resolution.'
}
if ($Phase -eq 'Instances') {
    $inventory = (Call studio_list_instances).instances
    $workspace = ($inventory | Where-Object path -eq 'Workspace').id
    $starterGui = ($inventory | Where-Object path -eq 'StarterGui').id
    $created = @()
    function Create([string]$Parent,[string]$Class,[string]$Name,[hashtable]$Properties=@{}) {
        $r=Call studio_create_instance @{parent_id=$Parent;class_name=$Class;name=$Name;properties=$Properties}
        Check ($r.complete -eq $true) "Partial creation: $Name"
        $script:created += $r.instance
        return $r.instance
    }
    $folder=Create $workspace 'Folder' 'VojoProof'
    $model=Create $folder.id 'Model' 'Assembly'
    $part=Create $model.id 'Part' 'ProofPart' @{Position=(Typed Vector3 @(7,11,-3));Size=(Typed Vector3 @(6,2,4));Color=(Typed Color3 @(0.2,0.6,0.9));Anchored=$true;CanCollide=$false}
    $screen=Create $starterGui 'ScreenGui' 'VojoGui' @{ResetOnSpawn=$false;DisplayOrder=7;Enabled=$true}
    $panel=Create $screen.id 'Frame' 'Panel' @{Size=(Typed UDim2 @(0,360,0,180));Position=(Typed UDim2 @(0.5,-180,0.25,19));BackgroundColor3=(Typed Color3 @(0.1,0.2,0.3));Visible=$true}
    $label=Create $panel.id 'TextLabel' 'Title' @{Text='Vojo Rust GUI';TextSize=26;Size=(Typed UDim2 @(1,-24,0,48))}
    Create $panel.id 'TextButton' 'Action' @{Text='Test button'} | Out-Null
    Create $panel.id 'ImageLabel' 'Icon' @{Image='';ImageTransparency=0.2} | Out-Null
    Create $panel.id 'ImageButton' 'ImageAction' @{Image='';ImageTransparency=0.4} | Out-Null
    Create $panel.id 'UICorner' 'Corners' @{CornerRadius=(Typed UDim @(0.1,12))} | Out-Null
    $edit=Call studio_set_properties @{instance_id=$label.id;expected_sha256=$label.sha256;properties=@{Text='Vojo saved and reopened'}}
    Check ($edit.complete -eq $true) 'GUI edit failed'
    $move=Call studio_reparent_instance @{instance_id=$part.id;parent_id=$folder.id;expected_sha256=$part.sha256}
    Check ($move.complete -eq $true) 'Part reparent failed'
    $expected=@{instances=@();scripts=@{}}
    foreach ($item in $created) { $expected.instances += Call studio_read_properties @{instance_id=$item.id;properties=@($item.properties.Keys)} }
    foreach ($item in (Call studio_list_scripts).scripts) { $expected.scripts[$item.path]=(Call studio_read_script @{script_id=$item.id}).source }
    $expected | ConvertTo-Json -Depth 50 | Set-Content -LiteralPath (Join-Path $Root 'before-reopen.json') -Encoding utf8NoBOM
    Write-Output "Verified $($expected.instances.Count) native classes; ready to export and reopen."
}
if ($Phase -eq 'Reopen') {
    $expected=Get-Content -LiteralPath (Join-Path $Root 'before-reopen.json') -Raw | ConvertFrom-Json -AsHashtable
    $inventory=(Call studio_list_instances).instances
    foreach ($before in $expected.instances) {
        $matches=@($inventory | Where-Object path -eq $before.path)
        Check ($matches.Count -eq 1) "Missing reopened instance: $($before.path)"
        $after=Call studio_read_properties @{instance_id=$matches[0].id;properties=@($before.properties.Keys)}
        foreach ($key in $before.properties.Keys) { Check (($after.properties[$key] | ConvertTo-Json -Depth 10 -Compress) -eq ($before.properties[$key] | ConvertTo-Json -Depth 10 -Compress)) "Property changed after reopen: $($before.path).$key" }
    }
    $scripts = @((Call studio_list_scripts).scripts)
    Check ($scripts.Count -eq $expected.scripts.Count) 'Script count changed after reopen'
    foreach ($item in $scripts) { Check ($expected.scripts.ContainsKey($item.path)) "Unexpected reopened script: $($item.path)"; Check ((Call studio_read_script @{script_id=$item.id}).source -eq $expected.scripts[$item.path]) "Source changed after reopen: $($item.path)" }
    Write-Output "Save/reopen verified: $($expected.instances.Count) native classes and $($expected.scripts.Count) scripts."
}
