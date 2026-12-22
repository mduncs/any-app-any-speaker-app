param(
    [string]$Tray='D:\any-app-any-speaker-work\target\windows-tray\release\any-app-any-speaker-tray.exe',
    [string]$Daemon='D:\any-app-any-speaker-work\target\daemon-2\release\audio-routed.exe'
)
$ErrorActionPreference='Stop'
if ((Get-PSDrive D).Free -lt 10GB) {throw 'D: below 10 GB free.'}
$repo=Resolve-Path (Join-Path $PSScriptRoot '../../..')
$root=Join-Path $env:CARGO_TARGET_DIR ('install-proof-'+[guid]::NewGuid().ToString('N'))
$original=$env:LOCALAPPDATA
$started=$false
try {
    $env:LOCALAPPDATA=$root
    # Exercise the install script's file-copy branch only: no login or firewall.
    & (Join-Path $repo 'ops/windows/install.ps1') -Daemon $Daemon -Tray $Tray -SkipFirewall
    $installed=Join-Path $root 'AnyAppAnySpeaker'
    foreach($name in @('audio-routed.exe','any-app-any-speaker-tray.exe')) {
        $source=if($name -eq 'audio-routed.exe') {$Daemon} else {$Tray}
        if((Get-FileHash -LiteralPath $source).Hash -ne (Get-FileHash -LiteralPath (Join-Path $installed $name)).Hash) {throw 'Installed file differs.'}
    }
    & (Join-Path $PSScriptRoot 'hidden-start.ps1') -Executable (Join-Path $installed 'any-app-any-speaker-tray.exe')
    $data=Join-Path $root 'daemon'
    & (Join-Path $repo 'ops/windows/daemon-proof.ps1') -Action Start -Binary (Join-Path $installed 'audio-routed.exe') -DataDir $data
    $started=$true
    for($i=0;$i -lt 40;$i++) {
        Start-Sleep -Milliseconds 250
        if(Test-Path (Join-Path $data 'api-token')) {break}
    }
    & (Join-Path $PSScriptRoot 'hidden-start.ps1') -Executable (Join-Path $installed 'any-app-any-speaker-tray.exe') -LiveDataDir $data
    @{install=$installed;hashesMatch=$true;firewall=$false;login=$false;audible=$false} | ConvertTo-Json | Set-Content (Join-Path $PSScriptRoot '../test-results/lifetime.json')
} finally {
    if($started) {& (Join-Path $repo 'ops/windows/daemon-proof.ps1') -Action Stop -DataDir $data}
    $env:LOCALAPPDATA=$original
}
