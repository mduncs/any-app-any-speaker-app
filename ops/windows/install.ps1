# Developer file installer. For the four-file app and optional Nearby firewall
# setup, use build-setup.ps1 and double-click its output instead.
[CmdletBinding()]
param(
    [Parameter(Mandatory=$true)][string]$Daemon,
    [Parameter(Mandatory=$true)][string]$Tray,
    [string]$Cli,
    [switch]$SkipFirewall,
    [switch]$StartAtLogin,
    [string]$Media
)
$ErrorActionPreference = 'Stop'
$destination = Join-Path $env:LOCALAPPDATA 'AnyAppAnySpeaker'
$sources = @{
    'audio-routed.exe' = (Resolve-Path -LiteralPath $Daemon).Path
    'any-app-any-speaker-tray.exe' = (Resolve-Path -LiteralPath $Tray).Path
}
if ($Cli) { $sources['audio-route.exe'] = (Resolve-Path -LiteralPath $Cli).Path }
if ($Media) { $sources['aaas-media.exe'] = (Resolve-Path -LiteralPath $Media).Path }
foreach ($source in $sources.Values) {
    if (-not (Test-Path -LiteralPath $source -PathType Leaf)) { throw "Missing build artifact: $source" }
}
$adapters = @()
if (-not $SkipFirewall) {
    $adapters = @(Get-NetAdapter | Where-Object { $_.InterfaceDescription -eq 'Tailscale Tunnel' })
    if ($adapters.Count -gt 1) { throw 'Ambiguous Tailscale interface. Use -SkipFirewall to copy files only.' }
}
$name = 'any-app-any-speaker-tailnet'
$daemonPath = Join-Path $destination 'audio-routed.exe'
if ($adapters.Count -eq 1) {
    $administrator = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
    if (-not $administrator.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        throw 'Firewall setup needs an already elevated PowerShell. This script never prompts or elevates itself. Use -SkipFirewall to copy files only.'
    }
    if ([Management.Automation.WildcardPattern]::ContainsWildcardCharacters($adapters[0].Name)) {
        throw 'Tailscale alias contains wildcard characters. Use -SkipFirewall to copy files only.'
    }
    $existing = Get-NetFirewallRule -Name $name -ErrorAction SilentlyContinue
    if ($existing) {
        $program = $existing | Get-NetFirewallApplicationFilter
        $port = $existing | Get-NetFirewallPortFilter
        $network = $existing | Get-NetFirewallInterfaceFilter
        if ($program.Program -ne $daemonPath -or $port.Protocol -ne 'TCP' -or
            ($port.LocalPort -join ',') -ne '47310' -or ($network.InterfaceAlias -join ',') -ne $adapters[0].Name) {
            throw 'An existing firewall rule differs from this install. Review it before changing anything.'
        }
    }
}

# Never write through a junction, file symlink or hardlink. Check every target
# for a running app before touching the first one; don't stop anything here.
for ($dir = [IO.DirectoryInfo]::new($destination); $null -ne $dir; $dir = $dir.Parent) {
    if ($dir.Exists -and ($dir.Attributes -band [IO.FileAttributes]::ReparsePoint)) { throw 'Unexpected link in the installation path.' }
}
[IO.Directory]::CreateDirectory($destination) | Out-Null
foreach ($file in $sources.Keys) {
    $target = Join-Path $destination $file
    if (Test-Path -LiteralPath $target) {
        $item = Get-Item -LiteralPath $target -Force
        if ($item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) { throw "Unexpected target: $file" }
        [IO.File]::Open($target, 'Open', 'ReadWrite', 'None').Dispose()
    }
}
foreach ($entry in $sources.GetEnumerator()) {
    $target = Join-Path $destination $entry.Key
    $stage = Join-Path $destination ([guid]::NewGuid().ToString('N') + '.tmp')
    try {
        [IO.File]::Copy($entry.Value, $stage)
        if ([IO.File]::Exists($target)) {
            [IO.File]::Replace($stage, $target, "$stage.bak")
            [IO.File]::Delete("$stage.bak")
        } else { [IO.File]::Move($stage, $target) }
    } finally { [IO.File]::Delete($stage) }
}
if ($adapters.Count -eq 1 -and -not $existing) {
    # Both UDP ends send first. No unsolicited UDP allowance on the tunnel.
    New-NetFirewallRule -Name $name -DisplayName 'any-app-any-speaker (tailnet)' `
        -Direction Inbound -Action Allow -Enabled True -Profile Any `
        -Program $daemonPath -InterfaceAlias $adapters[0].Name `
        -RemoteAddress '100.64.0.0/10','fd7a:115c:a1e0::/48' -Protocol TCP -LocalPort 47310 | Out-Null
}
if ($StartAtLogin) {
    $startup = [Environment]::GetFolderPath('Startup')
    $shortcutPath = Join-Path $startup 'Any App, Any Speaker.lnk'
    if (-not (Test-Path -LiteralPath $shortcutPath)) {
        $shell = New-Object -ComObject WScript.Shell
        $shortcut = $shell.CreateShortcut($shortcutPath)
        $shortcut.TargetPath = Join-Path $destination 'any-app-any-speaker-tray.exe'
        $shortcut.WorkingDirectory = $destination
        $shortcut.Save()
    }
}
Write-Output "Installed in $destination. Opening the tray starts the sound service."
