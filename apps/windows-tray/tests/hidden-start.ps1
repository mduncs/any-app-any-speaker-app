param(
    [string]$Executable = (Join-Path $env:CARGO_TARGET_DIR 'release/any-app-any-speaker-tray.exe'),
    [string]$LiveDataDir
)
$ErrorActionPreference = 'Stop'
$taskRoot = Split-Path $PSScriptRoot -Parent
$resultDir = Join-Path $taskRoot 'test-results'
New-Item -ItemType Directory -Force -Path $resultDir | Out-Null
Add-Type @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;
public static class TrayWindowProbe {
    public delegate bool WindowCallback(IntPtr window, IntPtr param);
    [DllImport("user32.dll")] static extern bool EnumWindows(WindowCallback callback, IntPtr param);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window, out uint pid);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetWindowText(IntPtr window, StringBuilder text, int size);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetClassName(IntPtr window, StringBuilder text, int size);
    [StructLayout(LayoutKind.Sequential)] struct Rect { public int left, top, right, bottom; }
    [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr window, out Rect rect);
    [DllImport("user32.dll")] static extern bool GetClientRect(IntPtr window, out Rect rect);
    [DllImport("user32.dll")] static extern bool PostMessage(IntPtr window, uint message, IntPtr wparam, IntPtr lparam);
    [DllImport("user32.dll")] static extern bool PostThreadMessage(uint thread, uint message, IntPtr wparam, IntPtr lparam);
    [DllImport("user32.dll", EntryPoint="GetWindowLongW")] static extern int GetWindowLong(IntPtr window, int index);
    public static int[] Count(uint pid) {
        int total = 0, visible = 0, surfaces = 0, helpers = 0;
        EnumWindows((window, param) => {
            uint owner; GetWindowThreadProcessId(window, out owner);
            if (owner == pid) {
                total++;
                var title = new StringBuilder(256); GetWindowText(window, title, 256);
                var kind = new StringBuilder(256); GetClassName(window, kind, 256);
                Rect bounds; GetWindowRect(window, out bounds);
                if (title.ToString() == "Any App, Any Speaker") surfaces++;
                // Tao documents this zero-client-area layered event target as having
                // WS_VISIBLE solely to receive WM_PAINT. It is never displayed.
                Rect client; GetClientRect(window, out client);
                int extendedStyle = GetWindowLong(window, -20);
                bool helper = kind.ToString() == "Tao Thread Event Target" &&
                    client.right == client.left && client.bottom == client.top &&
                    (extendedStyle & 0x080800A0) == 0x080800A0;
                if (helper) helpers++;
                if (IsWindowVisible(window) && !helper) visible++;
            }
            return true;
        }, IntPtr.Zero);
        return new [] { total, visible, surfaces, helpers };
    }
    public static void CloseSurfaces(uint pid, bool quit) {
        uint thread = 0;
        EnumWindows((window, param) => {
            uint owner; uint current = GetWindowThreadProcessId(window, out owner);
            if (owner == pid) {
                var title = new StringBuilder(256); GetWindowText(window, title, 256);
                if (title.ToString() == "Any App, Any Speaker") {
                    thread = current;
                    if (!quit) PostMessage(window, 0x0010, IntPtr.Zero, IntPtr.Zero);
                }
            }
            return true;
        }, IntPtr.Zero);
        if (quit && thread != 0) PostThreadMessage(thread, 0x0012, IntPtr.Zero, IntPtr.Zero);
    }
    public static string[] Describe(uint pid) {
        var entries = new List<string>();
        EnumWindows((window, param) => {
            uint owner; GetWindowThreadProcessId(window, out owner);
            if (owner == pid) {
                var title = new StringBuilder(256); GetWindowText(window, title, 256);
                var kind = new StringBuilder(256); GetClassName(window, kind, 256);
                Rect bounds; GetWindowRect(window, out bounds);
                entries.Add(String.Format("class={0}; title={1}; visible={2}; size={3}x{4}", kind, title, IsWindowVisible(window), bounds.right-bounds.left, bounds.bottom-bounds.top));
            }
            return true;
        }, IntPtr.Zero);
        return entries.ToArray();
    }
}
'@
$trayProcess = $null
$previousAppData = $env:APPDATA
$previousWebviewData = $env:WEBVIEW2_USER_DATA_FOLDER
$previousWebviewArgs = $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS
try {
    $run=[guid]::NewGuid().ToString('N')
    $env:APPDATA = Join-Path $env:CARGO_TARGET_DIR "hidden-$run/appdata"
    $env:WEBVIEW2_USER_DATA_FOLDER = Join-Path $env:CARGO_TARGET_DIR "hidden-$run/webview"
    New-Item -ItemType Directory -Force -Path $env:APPDATA, $env:WEBVIEW2_USER_DATA_FOLDER | Out-Null
    $mode='down'
    if ($LiveDataDir) {
        $mode='live'
        $tokenDir=Join-Path $env:APPDATA 'any-app-any-speaker'
        New-Item -ItemType Directory -Force $tokenDir | Out-Null
        Copy-Item -LiteralPath (Join-Path $LiveDataDir 'api-token') -Destination (Join-Path $tokenDir 'api-token')
    }
    $debugListener = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, 0)
    $debugListener.Start()
    $debugPort = $debugListener.LocalEndpoint.Port
    $debugListener.Stop()
    $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = "--remote-debugging-port=$debugPort --remote-debugging-address=127.0.0.1 --mute-audio"
    # V15: the tray starts its service on launch; this check must never start one.
    $trayProcess = Start-Process -FilePath (Resolve-Path -LiteralPath $Executable).Path -ArgumentList '--no-autostart' -WindowStyle Hidden -PassThru
    $samples = @()
    for ($tick = 0; $tick -lt 40; $tick++) {
        Start-Sleep -Milliseconds 250
        $trayProcess.Refresh()
        if ($trayProcess.HasExited) { throw "The tray exited during startup: $($trayProcess.ExitCode)" }
        $counts = [TrayWindowProbe]::Count([uint32]$trayProcess.Id)
        $samples += @{ windows = $counts[0]; visible = $counts[1]; surfaces = $counts[2]; helpers = $counts[3] }
        if ($counts[1] -ne 0) {
            [TrayWindowProbe]::Describe([uint32]$trayProcess.Id) | Set-Content -LiteralPath (Join-Path $resultDir 'hidden-failure.txt')
            throw 'The tray opened a visible window during hidden startup.'
        }
    }
    $maximumWindows = ($samples.windows | Measure-Object -Maximum).Maximum
    $maximumSurfaces = ($samples.surfaces | Measure-Object -Maximum).Maximum
    if ($maximumSurfaces -lt 2) { throw 'Both hidden surface windows were not created during startup.' }
    $duplicate=Start-Process -FilePath (Resolve-Path -LiteralPath $Executable).Path -ArgumentList '--no-autostart' -WindowStyle Hidden -PassThru
    if (-not $duplicate.WaitForExit(10000)) {Stop-Process -Id $duplicate.Id;throw 'Duplicate tray stayed running.'}
    if ($duplicate.ExitCode -ne 0) {throw 'Duplicate tray failed instead of exiting cleanly.'}
    & node (Join-Path $PSScriptRoot 'native-ui.mjs') $debugPort $mode
    if ($LASTEXITCODE -ne 0) { throw 'The native webview bridge check failed.' }
    $finalCounts = [TrayWindowProbe]::Count([uint32]$trayProcess.Id)
    if ($finalCounts[1] -ne 0) { throw 'The webview check opened a visible window.' }
    [TrayWindowProbe]::CloseSurfaces([uint32]$trayProcess.Id,$false)
    Start-Sleep -Milliseconds 500
    $trayProcess.Refresh()
    if ($trayProcess.HasExited) {throw 'Closing the windows exited the tray.'}
    if ($LiveDataDir -and -not (Get-NetTCPConnection -LocalPort 47312 -State Listen -ErrorAction SilentlyContinue)) {throw 'Closing the windows stopped the service.'}
    $nativeQuit=$false
    if (-not $LiveDataDir) {
        & node (Join-Path $PSScriptRoot 'native-quit.mjs') $debugPort
        if ($LASTEXITCODE -eq 0) {$nativeQuit=$true}
        elseif ($LASTEXITCODE -ne 77) {throw 'Native Quit fixture failed.'}
    }
    if (-not $nativeQuit) {[TrayWindowProbe]::CloseSurfaces([uint32]$trayProcess.Id,$true)}
    if (-not $trayProcess.WaitForExit(10000)) {throw 'Tray event-loop quit did not exit.'}
    if ($LiveDataDir -and -not (Get-NetTCPConnection -LocalPort 47312 -State Listen -ErrorAction SilentlyContinue)) {throw 'Forced event-loop exit stopped the service.'}
    $result = @{ pid = $trayProcess.Id; mode=$mode; authenticatedQuit=$nativeQuit; duplicateExit=0; samples = $samples.Count; visibleWindows = 0; maximumWindows = $maximumWindows; hiddenSurfaces = $maximumSurfaces; zeroClientAreaTaoHelpers = ($samples.helpers | Measure-Object -Maximum).Maximum; seconds = 10 }
    $result | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $resultDir 'hidden-start.json')
    $result | ConvertTo-Json
} finally {
    # Terminate only the exact process created by this test.
    if ($trayProcess -and -not $trayProcess.HasExited) { Stop-Process -Id $trayProcess.Id }
    $env:APPDATA = $previousAppData
    $env:WEBVIEW2_USER_DATA_FOLDER = $previousWebviewData
    $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = $previousWebviewArgs
}
