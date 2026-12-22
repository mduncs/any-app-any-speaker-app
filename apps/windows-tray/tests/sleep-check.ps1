# Hidden windows sleep: launches one tray build hidden in this (non-interactive) session with an
# isolated profile and --no-autostart, reads its pages, and measures its process tree. With
# -Wake it also opens Settings, checks it draws, closes it and checks the page slept again.
# Live mode copies the running service's token so the pages poll real state (reads only).
param([Parameter(Mandatory)][string]$Executable, [string]$Label = 'tray', [switch]$Wake, [int]$Seconds = 20)
$ErrorActionPreference = 'Stop'
$here = $PSScriptRoot
$work = Join-Path $env:CARGO_TARGET_DIR "sleep-check-$Label"
if (Test-Path $work) { Remove-Item -Recurse -Force $work }
$env:APPDATA = Join-Path $work 'appdata'; $env:WEBVIEW2_USER_DATA_FOLDER = Join-Path $work 'webview'
$tokenDir = Join-Path $env:APPDATA 'any-app-any-speaker'
New-Item -ItemType Directory -Force -Path $tokenDir, $env:WEBVIEW2_USER_DATA_FOLDER | Out-Null
$realToken = Join-Path ([Environment]::GetFolderPath('ApplicationData')) 'any-app-any-speaker\api-token'
if (Test-Path $realToken) { Copy-Item -LiteralPath $realToken -Destination (Join-Path $tokenDir 'api-token') }
$l = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, 0); $l.Start(); $port = $l.LocalEndpoint.Port; $l.Stop()
$env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = "--remote-debugging-port=$port --remote-debugging-address=127.0.0.1 --mute-audio"
$tray = Start-Process -FilePath $Executable -ArgumentList '--no-autostart' -WindowStyle Hidden -PassThru
function Tree { $all = Get-CimInstance Win32_Process; $ids = [System.Collections.Generic.List[int]]::new(); $ids.Add($tray.Id)
  for ($i = 0; $i -lt $ids.Count; $i++) { $all | Where-Object { $_.ParentProcessId -eq $ids[$i] } | ForEach-Object { $ids.Add([int]$_.ProcessId) } }; $ids }
function Weight([int]$s) { $ids = Tree; $a = Get-Process -Id $ids -ErrorAction SilentlyContinue; $c0 = ($a | Measure-Object CPU -Sum).Sum
  Start-Sleep $s; $b = Get-Process -Id $ids -ErrorAction SilentlyContinue
  "{0}: {1} processes, {2} MB private, {3} % of one core over {4} s" -f $Label, $b.Count, [math]::Round(($b | Measure-Object PrivateMemorySize64 -Sum).Sum / 1MB, 1), [math]::Round(((($b | Measure-Object CPU -Sum).Sum - $c0) / $s) * 100, 2), $s }
try {
  Start-Sleep 8
  if ($tray.HasExited) { throw "tray exited: $($tray.ExitCode)" }
  & node (Join-Path $here 'sleep-check.mjs') $port hidden
  Start-Sleep 20
  Weight $Seconds
  if ($Wake) {
    & node (Join-Path $here 'sleep-check.mjs') $port show (Join-Path $work 'settings-awake.png')
    Weight 5
    $main = Get-Process -Id $tray.Id; Add-Type -Namespace W -Name U -MemberDefinition '[DllImport("user32.dll")] public static extern bool PostMessage(System.IntPtr h, uint m, System.IntPtr w, System.IntPtr l); [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern System.IntPtr FindWindow(string c, string t);'
    # Close the visible main window the way its close box does (WM_CLOSE): the tray hides it.
    Add-Type -Namespace W -Name E -MemberDefinition '[DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc f, System.IntPtr p); public delegate bool EnumProc(System.IntPtr h, System.IntPtr p); [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(System.IntPtr h, out uint pid); [DllImport("user32.dll")] public static extern bool IsWindowVisible(System.IntPtr h);'
    $closed = 0
    [W.E]::EnumWindows({ param($h, $p) $o = 0; [void][W.E]::GetWindowThreadProcessId($h, [ref]$o); if ($o -eq $tray.Id -and [W.E]::IsWindowVisible($h)) { [void][W.U]::PostMessage($h, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero); $script:closed++ }; $true }, [IntPtr]::Zero) | Out-Null
    "closed $closed visible window(s)"
    & node (Join-Path $here 'sleep-check.mjs') $port after
    Start-Sleep 10
    Weight $Seconds
  }
} finally {
  if (-not $tray.HasExited) { Stop-Process -Id $tray.Id }
}
