# Any App, Any Speaker — Windows tray

A standalone Tauri 2 client of the daemon's local API. It does not link, capture, render or otherwise control audio outside that API. The daemon owns discovery, privacy, routing guards, fallback and audio quality.

## Build and run

Run from this worktree in PowerShell. Rust's Windows MSVC toolchain, Visual Studio C++ build tools and the Microsoft Edge WebView2 runtime must already be installed. No global npm or Tauri CLI install is needed; the web frontend is plain JavaScript and CSS.

```powershell
$env:CARGO_TARGET_DIR = 'D:\any-app-any-speaker-work\target\windows-tray'
cargo build --release --manifest-path apps/windows-tray/Cargo.toml -j 4
Start-Process -FilePath "$env:CARGO_TARGET_DIR\release\any-app-any-speaker-tray.exe" -WindowStyle Hidden
```

The app normally starts with **both windows hidden**. A fresh install can pass `--setup` to open Settings instead. Click the jack-plug icon in the Windows notification area to open the flyout. Its right-click menu opens Show everything or the Inspector and can quit the tray. Closing the main window hides it. Clicking outside the flyout hides it.

The native client reads `%APPDATA%\any-app-any-speaker\api-token` on every request and talks only to `http://127.0.0.1:47312/v1`. The token never enters the webview. There is no browser CORS workaround, remote API setting, proxy support or redirect following. Responses are bounded and connection failures time out.

The sound service runs whenever the tray is open (V15). On launch, unless a service already answers, the tray starts `audio-routed.exe --audible` from the **same folder as the tray executable**, without a console; there is no Start button. Build/install the daemon separately, then put its executable beside the tray. While the service comes up the surfaces say **Starting…** with nothing to press. If it exits or can't start, they say **Sound service stopped**, give the reason, and offer one **Restart**. `--no-autostart` skips the start, for tests and checks only; an old `start-with-app` marker is ignored. Settings has **Open at login** (V17), off until someone turns it on: on makes the same Startup-folder shortcut `ops/windows/install.ps1 -StartAtLogin` makes (`Any App, Any Speaker.lnk`, pointing at the tray), off removes it, and the switch shows whether that shortcut exists. Quit requests `/v1/shutdown` and exits after the service acknowledges its clean stop. Closing a window leaves the service running. An older service that lacks shutdown support gets an update message; failed requests leave the tray available to retry. The tray keeps the last 8 KiB of service stderr in memory to explain startup failures. It saves a filtered event log in `%LOCALAPPDATA%\any-app-any-speaker\logs\audio-routed.log` with one previous file, each up to 256 KiB. Each line has a Unix timestamp and an event, with a numeric OS error where available. No raw stderr, paths, addresses, app names, tokens or backend reports go to disk. A failed log write leaves the service running. A session-local named mutex makes a second tray invocation exit quietly without opening a window.

## Use

**Add a computer** is at the top of the flyout and Show everything when this PC is on its own, and in Settings. Once paired, expand **Nearby** in Settings to manage the connection.

- **Nearby:** connect an Ethernet cable or join the same Wi-Fi. Open Any App, Any Speaker and start Nearby on both computers. Approve on both only if all eight digits match; otherwise cancel. No internet or account is required. Disconnect keeps the pairing. Forget removes it on this PC.
- **Different networks:** use Tailscale on both computers with the same account, then open Any App, Any Speaker on both. Discovery is automatic. The download button opens the fixed Windows download page in your browser; the app never handles sign-in.

The look follows renders 18, 19 and 23 in `docs/visual/` (rulings V1-V12 in `decisions/lead.md`), built as a Windows 11 dark surface: Segoe UI Variable, Fluent radii and control colours, matte. Colour only ever means a machine; sliders, switches and buttons are neutral.

- **Flyout:** playing apps are rows and machines are columns (This PC first, then the three most recently used; more machines live in Show everything). Each row starts with a rail in its machine's colour. A place is an outline when off, a soft tint at home and a bright pill with the delay when away. Off, a click moves the app; with *Play in more than one place* on, clicks add and remove places and removing the last brings the app home. Coloured Mac/PC tags appear only on duplicate names. Six rows show before the list scrolls; idle apps sit in one greyed *Not playing* line; up to four output tiles show, more fold into *Outputs · N*. The header has *Bring everything here*; the footer has *Show everything* and the settings gear. The flyout sizes its window to its content and keeps its bottom edge in place (`capabilities/flyout-fit.json`); without that permission it keeps the configured size.
- **Show everything:** the same grid with every output, grouped by machine, with live stereo meters on apps and outputs and the link (Ethernet or Wi-Fi, ping) on each machine header. Click a row to select it; the bottom strip shows its places, the delay choice labelled from the service's `profiles`, and *Bring home*. Hover a lit place for its delay graph, or a machine header for its ping graph; the graph mark pins up to four cards into *Watching*.
- **Settings and Inspector** open in the same window with a back button. The Inspector keeps the full route facts.

The UI replaces the complete state after every write and polls it every two seconds, recovering service restarts without event replay. Meters, activity and delays poll `/levels` at 10 Hz only while a window is visible. History is fetched only for a visible or pinned card, once a second with `since_t_ms`, and drawn as one static line. App icons come from `/icons/{id}` through the native bridge into a small blob cache; category glyphs stand in until they arrive. Older services that lack the visual-build fields keep working: no delay choice or places switch, and places move with `/unroute` and `/route`. Focus rings appear only after a Tab press (V11).

## Silent checks

```powershell
# Native loopback HTTP client tests; no daemon or audio endpoints.
cargo test --release --manifest-path apps/windows-tray/Cargo.toml -j 4

# One local development dependency; uses installed Chrome, downloads no browser.
npm ci --prefix apps/windows-tray --ignore-scripts --no-audit --no-fund --cache "$env:CARGO_TARGET_DIR\npm-cache"
npm test --prefix apps/windows-tray

# Just setup: isolated fixtures, no local service, discovery or browser handoff.
# Optionally set TRAY_SETUP_SHOTS to a directory for synthetic captures.
node apps/windows-tray/tests/nearby.mjs

# Release process stays hidden; verifies both actual WebView2 pages and bridge.
# Checks windows by its own PID, then terminates exactly that PID.
& apps/windows-tray/tests/hidden-start.ps1
```

Set `TRAY_TEST_BROWSER` to an installed Edge or Chrome executable if Chrome is elsewhere (on a Mac, `/Applications/Google Chrome.app/Contents/MacOS/Google Chrome`). UI tests use an ephemeral loopback fake HTTP server, fake bearer token and explicitly injected bridge. They run headless with audio muted, save the snapshots listed in `snapshots/README.md` first (`TRAY_SHOTS_ONLY=1` stops there), then check places in both modes, volume, the six-row and four-column limits, graph polling and pinning, older-service fallbacks, problems, safe text rendering, the down state and focus rings. Test results are local in `test-results/`; screenshots are intended for version control.

The hidden native check also tests Quit against an authenticated, empty-reply HTTP fixture when the local API port is free. It never starts an audio daemon; an occupied port skips this fixture rather than touching the existing service. The native smoke test uses isolated app data and WebView2 storage under the target directory. It samples the two product windows for ten seconds, inspects their actual hidden pages through a temporary loopback WebView2 debugging port, and verifies the real Tauri bridge/capabilities with missing-token and invalid-action requests. It never invokes daemon startup or opens a surface. It separately identifies Tao's zero-client-area layered, nonactivating event helper; that helper has `WS_VISIBLE` for event delivery but is not a product window. The test kills only the tray PID it created and restores its process-local environment overrides.

Tauri resource generation uses the minimal `build.rs`. The jack-plug icons (`icons/tray.rgba`, `icon.png`, `icon.ico`) are drawn from `web/glyphs.js` by `node apps/windows-tray/tests/make-icon.mjs`, which uses the same headless Chrome as the tests and also writes `snapshots/tray-icon-dark.png`. No build script downloads or runs a remote helper. Cargo.lock, node_modules, generated schemas and test scratch are ignored. Direct dependencies are permissively licensed; see [DEPENDENCIES.md](DEPENDENCIES.md).

Interactive tray placement, focus dismissal, DPI/multiple monitors and the appearance of native Mica still need a daytime desktop check. Signing remains untested; the additional silent integration and installer file-copy checks are described below.

The surfaces-3 checks add `tests/capture-real.ps1` (isolated native daemon pair, synthetic source only, DigitalSilence) and `tests/lifetime.ps1` (installer file-copy branch under temporary LOCALAPPDATA, hidden startup beside the daemon, duplicate invocation, window close and event-loop quit). Neither script enables sound, login startup or firewall changes. `tests/fixtures` retains unmodified API replies; the Inspector snapshot and the older-service checks replay them, and `tests/visual-fixture.mjs` holds the invented inventory for the visual snapshots. The Inspector separates required/held buffer, clock confidence, lateness percentiles and incidents from collapsed transport counters. Incident timestamps are elapsed stream time because the API supplies a monotonic timestamp, not wall-clock time. Missing measurements and missing retry durations remain absent.

