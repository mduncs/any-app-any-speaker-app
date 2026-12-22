param([string]$Binary='D:\any-app-any-speaker-work\target\daemon-2\release\audio-routed.exe')
$ErrorActionPreference='Stop'
if ((Get-PSDrive D).Free -lt 10GB) { throw 'D: below 10 GB free.' }
$root=Join-Path $env:CARGO_TARGET_DIR 'real-pair'
$fixtures=Join-Path $PSScriptRoot 'fixtures'
New-Item -ItemType Directory -Force -Path $root,$fixtures | Out-Null
$children=@()
function Api($Port,$Id,$Path,$Body=$null) {
    $token=(Get-Content (Join-Path $root "$Id/api-token") -Raw).Trim()
    $args=@{Uri="http://127.0.0.1:$Port/v1/$Path";Headers=@{Authorization="Bearer $token"};TimeoutSec=10}
    if ($Body) {$args.Method='POST';$args.ContentType='application/json';$args.Body=($Body|ConvertTo-Json -Compress)}
    Invoke-RestMethod @args
}
function Save($Name,$Data) { $Data | ConvertTo-Json -Depth 40 | Set-Content (Join-Path $fixtures "$Name.json") -Encoding utf8 }
try {
    foreach($spec in @(@('surface-source',47312,48310,48311,'surface-destination:48410:48411'),@('surface-destination',48412,48410,48411,'surface-source:48310:48311'))) {
        foreach($port in @($spec[1],$spec[2])) {if(Get-NetTCPConnection -LocalPort $port -State Listen -ErrorAction SilentlyContinue) {throw "Port $port in use; left alone."}}
        $id=$spec[0]
        $children+=Start-Process $Binary -ArgumentList @('--data-dir',"$root/$id",'--api-port',$spec[1],'--control-port',$spec[2],'--media-port',$spec[3],'--id',$id,'--name',$id,'--local-peer',$spec[4],'--test-source','--verify') -WindowStyle Hidden -PassThru -RedirectStandardOutput "$root/$id.stdout.log" -RedirectStandardError "$root/$id.stderr.log"
    }
    for($i=0;$i -lt 60;$i++) {
        Start-Sleep -Milliseconds 500
        try {$state=Api 47312 surface-source state;if($state.machines.Where({$_.id -eq 'surface-destination' -and $_.connected}).Count) {break}} catch {}
    }
    if(-not $state.machines.Where({$_.id -eq 'surface-destination' -and $_.connected}).Count) {throw 'Pair failed to connect.'}
    Save inventory $state
    $body=@{machine_id='surface-source';app_id='test:music';destination_machine_id='surface-destination';profile='listen'}
    $null=Api 47312 surface-source route $body
    Start-Sleep -Seconds 8
    Save state (Api 47312 surface-source state)
    Save levels (Api 47312 surface-source levels)
    Save receiver-levels (Api 48412 surface-destination levels)
    $null=Api 47312 surface-source app @{machine_id='surface-source';app_id='test:music';private=$true}
    try {$null=Api 47312 surface-source route $body;throw 'Private route accepted.'} catch {
        if(-not $_.ErrorDetails.Message) {throw}
        Save private-refusal ($_.ErrorDetails.Message|ConvertFrom-Json)
    }
    $null=Api 47312 surface-source app @{machine_id='surface-source';app_id='test:music';private=$false}
    $null=Api 47312 surface-source route $body
    Start-Sleep -Seconds 2
    Stop-Process -Id $children[1].Id
    Start-Sleep -Seconds 5
    Save offline (Api 47312 surface-source state)
} finally {
    foreach($child in $children) {if(-not $child.HasExited) {Stop-Process -Id $child.Id}}
}
