param(
    [int]$Seconds = 120,
    [ValidateSet('listen','watch','live')][string[]]$Profiles = @('listen','watch','live'),
    [ValidateSet('timer','null')][string]$Pace = 'timer'
)
$ErrorActionPreference = 'Stop'
if (-not $env:CARGO_TARGET_DIR) { throw 'Set CARGO_TARGET_DIR to the dedicated build directory first.' }
$binary = Join-Path $env:CARGO_TARGET_DIR 'release/audio-harness.exe'
if (-not (Test-Path -LiteralPath $binary)) { throw 'Run cargo build --release -p audio-harness first.' }
$results = Join-Path $env:CARGO_TARGET_DIR 'harness-validation'
New-Item -ItemType Directory -Force -Path $results | Out-Null
$failed = $false
foreach ($profile in $Profiles) {
    $receiveJson = Join-Path $results "$profile-$Pace-receive.local.json"
    $sendJson = Join-Path $results "$profile-$Pace-send.local.json"
    $receiveLog = Join-Path $results "$profile-$Pace-receive.log"
    $sendLog = Join-Path $results "$profile-$Pace-send.log"
    $receiver = Start-Process -FilePath $binary -WindowStyle Hidden -PassThru -RedirectStandardOutput $receiveLog -RedirectStandardError "$receiveLog.err" -ArgumentList @('receive','--loopback','--bind','127.0.0.1:47411','--peer','127.0.0.1:47412','--profile',$profile,'--seconds',$Seconds,'--pace',$Pace,'--out',"`"$receiveJson`"")
    Start-Sleep -Milliseconds 200
    $sender = Start-Process -FilePath $binary -WindowStyle Hidden -PassThru -RedirectStandardOutput $sendLog -RedirectStandardError "$sendLog.err" -ArgumentList @('send','--loopback','--bind','127.0.0.1:47412','--peer','127.0.0.1:47411','--profile',$profile,'--seconds',$Seconds,'--out',"`"$sendJson`"")
    Write-Output "$profile $Pace started: receiver PID $($receiver.Id), sender PID $($sender.Id)"
    $deadline = [DateTime]::UtcNow.AddSeconds($Seconds + 30)
    while (-not ($receiver.HasExited -and $sender.HasExited)) {
        if ([DateTime]::UtcNow -gt $deadline) {
            # These handles identify only the two processes this script started.
            if (-not $receiver.HasExited) { Stop-Process -Id $receiver.Id }
            if (-not $sender.HasExited) { Stop-Process -Id $sender.Id }
            throw "Loopback $profile exceeded its deadline."
        }
        Start-Sleep -Milliseconds 500
        $receiver.Refresh()
        $sender.Refresh()
    }
    $receiver.WaitForExit()
    $sender.WaitForExit()
    Get-Content -LiteralPath $receiveLog
    if ($receiver.ExitCode -ne 0 -or $sender.ExitCode -ne 0) {
        $failed = $true
        Get-Content -LiteralPath "$receiveLog.err","$sendLog.err"
    }
}
if ($failed) { exit 1 }
exit 0
