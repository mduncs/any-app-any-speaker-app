# Setup for agents

Build from the repository root on each computer. This is source-only personal software; installation is not proof that routing sounds right.

## Arrange the human steps first

Ask your person once to be available for these steps:

- Pick a connection. **Nearby** needs only the same private network or a cable, and a person at both screens to compare eight digits. For **Tailscale**, install it and sign in on both computers, on the same tailnet **and as the same Tailscale user**. Tagged machines are not accepted.
- On the Mac, approve the locally built, non-notarized app with **Open Anyway** in Privacy & Security if macOS blocks it. For an ad-hoc build this may be necessary. Click the app's **Allow** card, then approve system audio recording in the system dialog. Startup itself does not request permission.
- On Windows, choose **More info → Run anyway** if SmartScreen blocks the unsigned build.
- Approve Windows' administrator prompt when opening an elevated PowerShell for firewall installation. The installer never elevates itself. Alternatively, agree to `-SkipFirewall`: files install without elevation, but inbound control connections may be blocked. Either computer can establish the control connection; if neither direction works, peers cannot connect.

Never bypass those approvals. Missing prerequisites may require the person to install developer tools or WebView2 too.

## Mac

Check macOS 14.2 or later, Rust 1.91 or later, Swift 6 and Apple's command line tools:

```sh
sw_vers -productVersion
rustc --version
cargo --version
swift --version
xcode-select -p
tailscale version
tailscale status
```

The standalone Tailscale app may expose its CLI at `/Applications/Tailscale.app/Contents/MacOS/Tailscale` instead of on PATH. Only Apple silicon has been tested; reliable local silencing of a remotely moved app requires macOS 26 or later.

```sh
export CARGO_TARGET_DIR="$PWD/target"
cargo build --release -p audio-routed -p audio-route -p backend-mac
apps/mac-menubar/scripts/build-app.sh
```

Building `backend-mac` also builds the `backend-mac-proof` executable required by the bundler. The script bundles both helpers and builds Swift with two jobs. It leaves the bundle unsigned by default. To sign, set `SIGN_APP=1` and `SIGN_IDENTITY` to a certificate hash or name from `security find-identity -v -p codesigning`; without an identity the script stops.

For another person's machine, use their stable Apple Development identity's certificate hash as `SIGNING_IDENTITY_HASH`:

```sh
APP="apps/mac-menubar/bundle/Any App, Any Speaker.app"
for binary in audio-routed backend-mac-proof AnyAppAnySpeaker; do
  codesign --force --sign "$SIGNING_IDENTITY_HASH" "$APP/Contents/MacOS/$binary"
done
codesign --force --sign "$SIGNING_IDENTITY_HASH" "$APP"
```

An ad-hoc signature is another local option, but permission may be lost after rebuilding. Neither option notarizes the app. Agree on signing before starting; do not re-sign an installed app without agreement.

Copy `apps/mac-menubar/bundle/Any App, Any Speaker.app` to `/Applications` using Finder or `ditto`, then open that installed copy when the person is available. Opening starts the service. **Open at login** in the gear menu is off by default.

To uninstall, turn off **Open at login**, choose **Quit** in the app, and move the installed bundle to Trash. The CLI remains at `target/release/audio-route`. Keep the data folder unless the person explicitly wants preferences and trust keys removed.

## Windows

Use Windows 11 and PowerShell with Rust's MSVC toolchain, Visual Studio C++ build tools and WebView2 installed. Check:

```powershell
[Environment]::OSVersion.Version
rustc --version
cargo --version
rustup show active-toolchain
Get-Command cl.exe
Get-ChildItem "${env:ProgramFiles(x86)}\Microsoft\EdgeWebView\Application" -Filter msedgewebview2.exe -Recurse -ErrorAction SilentlyContinue
tailscale version
tailscale status
```

If `cl.exe` is absent, check in a Visual Studio Developer PowerShell before concluding the tools are missing. WebView2 can also be installed per user under `$env:LOCALAPPDATA\Microsoft\EdgeWebView\Application`; check there or in Installed apps if the command finds nothing. No global npm or Tauri CLI is needed.

```powershell
cargo build --release -p audio-routed -p audio-route
cargo build --release --manifest-path apps/windows-tray/Cargo.toml
./ops/windows/install.ps1 -Daemon target\release\audio-routed.exe -Cli target\release\audio-route.exe -Tray apps\windows-tray\target\release\any-app-any-speaker-tray.exe
```

These paths assume `CARGO_TARGET_DIR` is unset; adjust artifact paths if it is set. Run installation from an already elevated PowerShell, or append `-SkipFirewall`. The rule allows TCP 47310 for the installed service only on the Tailscale interface; media uses UDP 47311 with both ends sending first. Tailnet policy must permit that traffic.

Open `%LOCALAPPDATA%\AnyAppAnySpeaker\any-app-any-speaker-tray.exe` to start the service. **Open at login** is off by default; `-StartAtLogin` explicitly enables it during installation.

To uninstall, disable **Open at login**, choose **Quit**, then remove the installation folder. If installed, remove firewall rule `any-app-any-speaker-tailnet` from an elevated PowerShell with `Remove-NetFirewallRule -Name any-app-any-speaker-tailnet`. Retain `%APPDATA%\any-app-any-speaker` unless data removal is requested.

## Verify silently

Never route, play, mute or change a real app's volume. Never change a default output or make a sound. The person does the first listen. With an existing installation, check for saved routes before opening: startup may resume them. Do not launch an installation that could resume sound without the person's involvement.

The local API is `http://127.0.0.1:47312/v1`. Each GET needs `Authorization: Bearer <token>`. The service creates `api-token` in `~/Library/Application Support/any-app-any-speaker/` on Mac or `%APPDATA%\any-app-any-speaker\` on Windows. Read it locally into memory; never print it, put it in chat, or expose it in command arguments or logs.

Use an in-process HTTP client to GET `/doctor`: expect an empty problem array, `[]`. GET `/state`: expect both machines online and connected, with no local `capture_permission` problem. Permission is reported through problems, not a separate permission boolean. Do not call `/permission` yourself; let the person use **Allow**. Run `target/release/audio-route status` and `target/release/audio-route doctor` on Mac, or the installed `audio-route.exe` equivalents on Windows. These are read-only.

If a peer is missing, check Tailscale sign-in, same user, both apps open, tailnet policy and the firewall. Missing permission needs the person's system approval. App-wide equalizers such as iQualize can capture every app and replay it locally, making sound play twice; explain the warning and let the person decide what to disable.
