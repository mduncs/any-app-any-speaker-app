# Any App, Any Speaker — Mac menu bar

Native SwiftUI client for the loopback daemon API. No engine code or third-party dependencies. Requires macOS 14.2+ and a Swift 6 toolchain; macOS 26+ uses the real Liquid Glass API. Earlier systems use ultra-thin material.

## Build and run

From this directory, after building `audio-routed` and `backend-mac-proof` with cargo into the same `CARGO_TARGET_DIR` (default: `target/` at the repository root):

```sh
./scripts/build-app.sh
# Launch only when you want a menu bar item:
"./bundle/Any App, Any Speaker.app/Contents/MacOS/AnyAppAnySpeaker"
```

The script runs `swift build -j 2 --scratch-path "$CARGO_TARGET_DIR/swift" --configuration release` (through a private memory guard on md's Mac, when `ops/mac/build-env.sh` is present), wraps the executable in an `.app` (sign with `SIGN_APP=1` and `SIGN_IDENTITY`), and sets `LSUIElement`. It uses no Xcode project or xcodebuild. No SwiftPM dependencies are downloaded.

The client reads `~/Library/Application Support/any-app-any-speaker/api-token`, never logs the token, and connects only to `http://127.0.0.1:47312/v1`. Normal startup creates a status item only. Use **Add a computer** when alone, or **Show everything → Computers** at any time. Launching with `--setup` opens Computers directly, without starting a pairing. Closing a window leaves the menu app running; Quit is in its gear menu.

For **Nearby**, join the same Wi-Fi or connect an Ethernet cable and choose **Start Nearby** on both computers. No account or internet is required. Compare all eight digits and approve on both computers only if they match. Otherwise cancel. The sound service remembers the pairing; disconnect and reconnect it from Computers. **Forget** removes only the pairing on this Mac. For computers on different networks, sign in to Tailscale with the same account and open Any App, Any Speaker on both.

The sound service runs whenever the app is open (V15). Launch connects to a service that is already answering and otherwise starts one, on the first launch too; there is no Start button. While it comes up the panel says **Starting…** and offers nothing to press. If it exits or can't start, the panel says **Sound service stopped**, gives the reason when there is one, and offers one **Restart**. `--no-autostart` skips the start, for tests and checks only. The gear menu's **Open at login** (V17) registers the app with `SMAppService.mainApp` and shows the system's own record; it is off until someone turns it on. To find the service, the app first looks for `Contents/MacOS/audio-routed` inside its app bundle, then checks the `AUDIO_ROUTED_PATH=/absolute/path/to/audio-routed` development override, beside the executable/app, `~/.local/bin`, and `/usr/local/bin`. The client never installs a service. The capture-permission problem and empty app state offer **Allow**, which explicitly asks the daemon through `/v1/permission` and refreshes state. If permission is still missing, **Open System Settings** opens Screen & System Audio Recording. Quit requests `/v1/shutdown` before exiting; closing the window leaves the service running. Missing endpoints show an update message. A stopped service is reported in words, including a taken port, using a bounded diagnostic tail rather than raw logs.

Per-app volume commits on drag end. Destination menus and matrix dots change routes; apps without explicit routes are shown at their default home output. Restore home removes explicit routes. Context menus expose mute, private and Live/Watch/Listen. The daemon enforces feedback protection and private routing. Global pause and rules use the same API. Network failures disable stale controls and reconnect; successful writes and SSE replace the full model, retaining server messages in words.

## Silent checks and snapshots

Run signed `ClientChecks --nearby-only` for offline pairing payload checks, or the signed app executable with `--snapshot <directory> --setup-only` for synthetic first-run, comparison, connected and minimum-width previews.

Run the signed executable with `--check-menu-motion [capture.png]` for the offscreen menu check. It creates a nonactivating test panel, intercepts window ordering, and exercises geometry, rapid close/reopen, Reduce Motion, first-click acceptance, live levels and sticky rows against a fixture. The optional PNG shows both disclosures expanded. It does not install a status item or event monitors, run the service, use audio, or prove the on-screen compositor or native menu tracking.

```sh
./scripts/typecheck.sh
./scripts/test-client.sh
"$CARGO_TARGET_DIR/swift/debug/AnyAppAnySpeaker" --snapshot "$PWD/snapshots"
```

The check scripts use `ops/mac/swift-guarded.sh`, the lead-authorized capped Swift lane for this package. It waits for calm memory and keeps scratch on Jupiter. `typecheck.sh` now builds separate SwiftPM modules, so it catches import/type-name ambiguities that the previous combined-source check missed. `test-client.sh` runs two focused integration scenarios against a tiny authenticated Python loopback server, including `/bring-here` and its partial-success notice, state, nullable measurements, scoped IDs, writes, refusals, authentication and SSE/EOF. It stops its server and removes its fixtures. No real daemon or device is used.

`--snapshot` runs **before NSApplication startup**: no delegate, status item, NSWindow, focus, network, daemon process or sound. SwiftUI ImageRenderer draws the shared view content in light and dark, producing ten PNGs: popover, Mixer, Routes, Inspector and daemon-down. Its built-in state is deterministic and labels example measurements in Inspector. The snapshot environment freezes glass as a translucent fill and rim, draws shared menu labels without NSMenu, and clips scroll content to its viewport without NSScrollView; these native layers do not render correctly through ImageRenderer. This proves layout and content, not live material, native menu appearance or scrolling. The colored wallpaper is snapshot context only, matching the workup; live surfaces use the desktop/system appearance.

Actual verification and design differences are recorded in `reports/mac-menubar-2.md` at the repository root. Snapshot fixture content is limited to the v1 API: two machines, six apps, three outputs, and opposite-direction Music/Steam routes. No microphone, AirPlay or iOS support is implied. Popover delays and route pills use measured API fields (a dash when unknown); mixer gain labels use the app's linear volume converted to dB. “Bring everything here” sends the bulk API request and displays the daemon's notice briefly.

The surfaces-4 edits match U8–U12: playing/routed apps lead, idle apps have a “Not playing” group (collapsed in the popover), daemon playback is hidden, and the gear settings include “Show virtual outputs,” off initially with used outputs retained. Shared presentation helpers classify problem codes and format measurements. Routine facts use route badges and Inspector text; unknown codes stay visible. Optional runtime activity, retry duration and delay reason are decoded compatibly. These edits were made on Windows: Mac screenshots remain stale until the lead runs the guarded compile/test/render commands above.
