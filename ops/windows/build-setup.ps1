# Package trusted release artifacts only. No network, app launch or installation.
# Sign the four inputs first if distributing; sign the resulting setup EXE last.
[CmdletBinding()]
param(
    [Parameter(Mandatory=$true)][string]$ReleaseDir,
    [Parameter(Mandatory=$true)][string]$OutputFile
)
$ErrorActionPreference = 'Stop'
$csc = Join-Path ([Environment]::GetFolderPath('Windows')) 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
$release = (Get-Item -LiteralPath $ReleaseDir).FullName
$output = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputFile)
if ([IO.Path]::GetExtension($output) -ne '.exe' -or (Test-Path -LiteralPath $output)) {
    throw 'Choose a new .exe output filename.'
}
$parent = [IO.Path]::GetDirectoryName($output)
if ($release.Contains(',') -or $parent.Contains(',')) { throw 'Use build directories without commas (csc resource separator).' }
[IO.Directory]::CreateDirectory($parent) | Out-Null
$base = Join-Path $parent ('package-' + [guid]::NewGuid().ToString('N'))
$hashes = @()
$flags = @('/nologo','/target:winexe','/platform:x64','/optimize+','/warnaserror+',
    "/win32manifest:$PSScriptRoot\Setup.manifest", "/out:$base.exe", "/resource:$base.sha256,payload.sha256")
$icon = Join-Path $PSScriptRoot '..\..\apps\windows-tray\icons\icon.ico'
if (Test-Path -LiteralPath $icon -PathType Leaf) { $flags += "/win32icon:$icon" }
foreach ($name in 'any-app-any-speaker-tray.exe','audio-routed.exe','audio-route.exe','aaas-media.exe') {
    $file = Get-Item -LiteralPath (Join-Path $release $name)
    if ($file.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "Not a regular file: $name" }
    $reader = [IO.BinaryReader]::new([IO.File]::OpenRead($file.FullName))
    try {
        if ($reader.ReadUInt16() -ne 0x5a4d) { throw "Not an executable: $name" }
        $reader.BaseStream.Position = 0x3c
        $reader.BaseStream.Position = $reader.ReadUInt32()
        if ($reader.ReadUInt32() -ne 0x4550 -or $reader.ReadUInt16() -ne 0x8664) { throw "Not a Windows x64 build: $name" }
    } finally { $reader.Dispose() }
    $hashes += (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash + '  ' + $name
    $flags += "/resource:$($file.FullName),$name"
}
try {
    [IO.File]::WriteAllLines("$base.sha256", [string[]]$hashes, [Text.Encoding]::ASCII)
    & $csc @flags "$PSScriptRoot\Package.cs" "$PSScriptRoot\Firewall.cs" "$PSScriptRoot\Setup.cs"
    if ($LASTEXITCODE -ne 0) { throw 'Setup compilation failed.' }
    $check = Start-Process -FilePath "$base.exe" -ArgumentList '--verify' -PassThru -Wait
    if ($check.ExitCode -ne 0) { throw "Setup payload check failed ($($check.ExitCode))." }
    [IO.File]::Move("$base.exe", $output)
    $hashes
    Get-FileHash -LiteralPath $output -Algorithm SHA256
} finally {
    [IO.File]::Delete("$base.sha256")
    [IO.File]::Delete("$base.exe")
}
