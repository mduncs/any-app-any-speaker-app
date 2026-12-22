# Explicit silent test operations for winsh. Only recorded, identity-checked
# processes started by this script may be stopped by it.
[CmdletBinding()]
param(
    [ValidateSet('Start','Stop','State','Levels','Route','Unroute','LowStart','LowPlay')][string]$Action='State',
    [string]$DataDir='D:\any-app-any-speaker-work\soak\integration-daemon',
    [string]$Binary='D:\any-app-any-speaker-work\target\integration\release\audio-routed.exe',
    [string]$App='test:music',
    [string]$Destination,
    [string]$Output,
    [ValidateSet('listen','watch','live')][string]$Profile='listen',
    [int]$Frames=480000
)
$ErrorActionPreference='Stop'
$absolute=[IO.Path]::GetFullPath($DataDir)
$workspace=[IO.Path]::GetFullPath('D:\any-app-any-speaker-work') + '\'
if (-not $absolute.StartsWith($workspace,[StringComparison]::OrdinalIgnoreCase)) { throw 'Proof data must stay under D:\any-app-any-speaker-work.' }
if ((Get-PSDrive D).Free -lt 10GB) { throw 'D: is below 10 GB free; stop.' }
New-Item -ItemType Directory -Path $absolute -Force | Out-Null
function Save-Process($Process,$Record) {
    @{pid=$Process.Id;started=$Process.StartTime.ToUniversalTime().Ticks;binary=$Process.Path} |
        ConvertTo-Json | Set-Content -LiteralPath (Join-Path $absolute $Record)
}
function Stop-Recorded($Record) {
    $file=Join-Path $absolute $Record
    if (-not (Test-Path -LiteralPath $file)) { return }
    $saved=Get-Content -LiteralPath $file -Raw | ConvertFrom-Json
    $process=Get-Process -Id $saved.pid -ErrorAction SilentlyContinue
    if ($process -and $process.StartTime.ToUniversalTime().Ticks -eq $saved.started -and $process.Path -eq $saved.binary) {
        Stop-Process -Id $process.Id
    } elseif ($process) { throw 'The recorded PID now belongs to a different process; it was left alone.' }
}
function Api($Path,$Body=$null) {
    $token=(Get-Content -LiteralPath (Join-Path $absolute 'api-token') -Raw).Trim()
    $headers=@{Authorization="Bearer $token"}
    $parameters=@{Uri="http://127.0.0.1:47312/v1/$Path";Headers=$headers;TimeoutSec=10}
    if ($null -ne $Body) { $parameters.Method='Post';$parameters.ContentType='application/json';$parameters.Body=($Body | ConvertTo-Json -Compress) }
    Invoke-RestMethod @parameters
}
switch ($Action) {
    'Start' {
        if (Get-NetTCPConnection -LocalPort 47312 -State Listen -ErrorAction SilentlyContinue) { throw 'The local API port is already in use; no existing daemon was touched.' }
        $arguments=@('--data-dir',('"'+$absolute+'"'),'--test-source','--verify')
        $process=Start-Process -FilePath $Binary -ArgumentList $arguments -WindowStyle Hidden -PassThru `
            -RedirectStandardOutput (Join-Path $absolute 'stdout.log') -RedirectStandardError (Join-Path $absolute 'daemon.log')
        Save-Process $process 'daemon-process.json'
        @{pid=$process.Id;data_dir=$absolute} | ConvertTo-Json
    }
    'Stop' { Stop-Recorded 'helper-process.json';Stop-Recorded 'daemon-process.json' }
    'State' { Api 'state' | ConvertTo-Json -Depth 12 }
    'Levels' { Api 'levels' | ConvertTo-Json -Depth 12 }
    'Route' {
        $state=Api 'state'
        if (-not $Destination) { throw 'Supply -Destination with the peer StableID from State.' }
        $body=@{machine_id=$state.this_machine_id;app_id=$App;destination_machine_id=$Destination;profile=$Profile}
        if ($Output) { $body.output_id=$Output }
        Api 'route' $body | ConvertTo-Json -Depth 12
    }
    'Unroute' { $state=Api 'state';Api 'unroute' @{machine_id=$state.this_machine_id;app_id=$App} | ConvertTo-Json -Depth 12 }
    'LowStart' {
        $helper=Join-Path (Split-Path -Parent $Binary) 'capture-helper.exe'
        $go=Join-Path $absolute ('go-'+[Guid]::NewGuid().ToString('N'))
        Set-Content -LiteralPath (Join-Path $absolute 'helper-go-path') -Value $go
        $process=Start-Process -FilePath $helper -ArgumentList @($Frames,('"'+$go+'"')) -WindowStyle Hidden -PassThru `
            -RedirectStandardOutput (Join-Path $absolute 'helper.log') -RedirectStandardError (Join-Path $absolute 'helper-error.log')
        Save-Process $process 'helper-process.json'
        @{pid=$process.Id;app_id=$helper.ToLowerInvariant();frames=$Frames} | ConvertTo-Json
    }
    'LowPlay' { $go=(Get-Content -LiteralPath (Join-Path $absolute 'helper-go-path') -Raw).Trim();New-Item -ItemType File -Path $go -ErrorAction Stop | Out-Null }
}
