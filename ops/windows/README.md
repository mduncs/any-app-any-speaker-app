# Windows setup

Build the portable companion in `bridge/net/link`: `go build -tags aaas_app -trimpath -ldflags="-s -w" -o <release-dir>\aaas-media.exe .` with a Windows x64 Go toolchain. This omits private build machine addresses and service-forwarding modes. The existing managed lab pair uses a different companion and updater.

From a trusted checkout on x64 Windows, put the release builds of
`any-app-any-speaker-tray.exe`, `audio-routed.exe`, `audio-route.exe` and
`aaas-media.exe` together. Build with Windows PowerShell 5.1 and the inbox
.NET Framework compiler. Choose an unused output filename.

```powershell
.\ops\windows\build-setup.ps1 -ReleaseDir .\target\release -OutputFile .\dist\Any-App-Any-Speaker-Setup.exe
```

The build runs the following check before publishing the local file. It verifies
the four embedded names and SHA-256 hashes, without opening a window, unpacking,
installing, changing firewall rules or launching the app.

```powershell
$p = Start-Process .\dist\Any-App-Any-Speaker-Setup.exe -ArgumentList '--verify' -Wait -PassThru
if ($p.ExitCode -ne 0) { throw 'Invalid setup package' }
.\ops\windows\check-setup.ps1 -SetupFile .\dist\Any-App-Any-Speaker-Setup.exe -ScratchDir .\checks.noindex\first-run
```

Checksums detect accidental damage, not publisher identity. For distribution,
sign the four inputs before building and the finished setup afterward. Only the
setup EXE is needed on a PC with .NET Framework 4.8 and Edge WebView2.

Double-click normally. **Install** adds the app to Start for this user.
**Start at login** is opt-in; repair preserves existing login shortcuts.
**Open setup** starts the tray and sound service and opens Settings. Neither
installation nor repair quits a running app. When changing versions, the
previous dedicated app directory is preserved beside it as
`AnyAppAnySpeaker.previous-<id>`. Settings and pairings are outside both.

Only the two optional **Allow** buttons request administrator approval. They
create inbound rules in the **Any App, Any Speaker** firewall group:

- **Nearby**: only `aaas-media.exe`, UDP 47317/47319 and TCP 47318. Local subnet
  on Private/Domain; on Public, only wired 169.254/16 to 169.254/16 plus the
  discovery multicast destination on UDP 47317. For a static private address
  on a trusted cable, set only that Ethernet connection to Private.
- **Tailscale**: only `audio-routed.exe`, TCP 47310 on the one Tailscale Tunnel
  adapter, from 100.64.0.0/10 or fd7a:115c:a1e0::/48. No Tailscale dependency
  for Nearby. After installing Tailscale, run setup again to allow it.

To undo, remove only these app rules in Windows Defender Firewall with Advanced
Security. Switch off **Open at login** in the app, quit it, and remove its Start
shortcut and `%LOCALAPPDATA%\AnyAppAnySpeaker` app folder. Keep
`%APPDATA%\any-app-any-speaker` to retain settings and identity.

For developer builds, `install.ps1` keeps the separate `-Daemon`, `-Tray` and
optional `-Cli`, `-Media` paths. Use `-SkipFirewall` for file-only installs.
Without it, the legacy Tailscale rule requires an already elevated shell if the
adapter exists. The script neither elevates itself nor adds Nearby rules.
