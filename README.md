# Any App, Any Speaker

## What it is

A Mac menu bar app and a Windows tray app that send one app's sound to an output on another computer. The two connect directly over the same Wi-Fi or an Ethernet cable, or over [Tailscale](https://tailscale.com) when they're on different networks. Firefox on the Mac can play through the PC's speakers while Music keeps playing on the Mac. A PC game can play in the Mac's headphones. Each computer runs a small sound service; the two apps are views of it.

![The Mac menu: playing apps are rows, computers are columns](apps/mac-menubar/snapshots/panel-two-machines-dark.png)

## Connect two computers

On the same private network or a direct cable, choose **Start Nearby** on both, compare the eight digits on the two screens, and approve on each if they match. No account or internet is needed. On different networks, sign in to the same Tailscale account on both and the other computer appears by itself.

Then start sound in an app, choose it in **Routes** on the Mac or **Show everything** on Windows, and pick an output.

## Features

**The menu.** Playing apps are rows and computers are columns. Click a computer to move an app there. A moved app shows its delay in milliseconds where it plays. Outputs sit underneath as tiles with level meters; clicking one of this computer's outputs makes it the system's default output, as the Sound menu does. The same layout is used on both systems.

**Show everything.** A larger window with every output on every computer, live stereo meters for apps and outputs, each computer's link (Wi-Fi or Ethernet) and ping, and a delay graph for any route. Up to four graphs can be pinned.

**Delay profiles.** Each route picks a buffer for what it carries:

| Profile | For | Behaviour |
|---|---|---|
| Listen | Music, podcasts | Generous buffer, retransmits lost packets, the aim is no dropouts |
| Watch | Video, browsers | Target of 100 ms or less end to end on Wi-Fi |
| Live | Games, calls | As low as the network allows; rare lost packets are concealed |

**Quality.** Audio travels as uncompressed 24-bit PCM (L24), normally at 48 kHz stereo. Listen and Watch preserve samples between clock-drift corrections, which happen in digital silence or a quiet passage where possible and are counted when forced. Live resamples continuously to keep delay low. Volume changes, mixing and resampling can prevent bit-exact playback; the service reports that in its measurements.

**Microphones and line inputs.** An input can be sent to one chosen output on the other computer. It's off until you press **Send**, and **Stop** works at either end.

**Moves on one computer.** Moving an app between two outputs of the same computer skips the network entirely.

**Fallback.** If an output disconnects, the app can go back to its original output (a setting).

**Settings.** More than one output per app (off by default), going back to the original output, and opening at login (off by default).

**Command line.** `audio-route status`, `apps`, `outputs` and `doctor` talk to the same service.

## Requirements

- Two computers on the same private network, or Tailscale on both, signed in to the same account.
- Mac: macOS 14.2 or later (Core Audio process taps). Only built and tested on Apple silicon. Keeping an app silent on its own computer while it plays elsewhere works reliably from macOS 26. Developed on macOS 27.
- Windows: Windows 11, tested on build 26200. The tray uses the WebView2 runtime that ships with Windows 11.
- To build: Rust 1.91 or later; Go 1.25.6 or later for the Nearby helper; Swift and the Xcode command line tools for the Mac app; the MSVC toolchain and Visual Studio C++ build tools on Windows.

## Build and install

There is no downloadable build yet. Build from source, or [have your agent do it](SETUP-FOR-AGENTS.md).

Mac:

```sh
export CARGO_TARGET_DIR="$PWD/target"
cargo build --release -p audio-routed -p audio-route -p backend-mac
apps/mac-menubar/scripts/build-app.sh
```

The script bundles the service inside the app and prints the bundle path. By default it leaves the bundle unsigned; see the setup guide for local signing. Copy it to Applications and open it. The menu's **Allow** card asks for system audio recording permission when you click it.

Windows, from an elevated PowerShell:

```powershell
cargo build --release -p audio-routed -p audio-route
cargo build --release --manifest-path apps/windows-tray/Cargo.toml
./ops/windows/install.ps1 -Daemon target\release\audio-routed.exe -Cli target\release\audio-route.exe -Tray apps\windows-tray\target\release\any-app-any-speaker-tray.exe
```

Files go to `%LOCALAPPDATA%\AnyAppAnySpeaker`. The installer adds one firewall rule for the service's control port, limited to the Tailscale interface. `-StartAtLogin` adds a Startup shortcut. This developer install covers Tailscale only; for Nearby on Windows, build the setup EXE described in `ops/windows/README.md`.

Opening either app starts its sound service; there is no Start button. Quitting the app stops the service and puts every app's sound back where it was. Closing a window leaves it running.

## How it works

```
app ──capture──▶ sound service ═ Nearby or Tailscale ═▶ sound service ──▶ output
                      ▲                                    ▲
               menu bar / tray app                  menu bar / tray app
               (local HTTP API)                     (local HTTP API)
```

- **Capture.** Per-app capture on both systems, with no driver: Core Audio process taps on the Mac, WASAPI process loopback on Windows.
- **Transport.** Nearby uses local IPv4 discovery, a TLS 1.3 control connection and WireGuard for the audio. Over Tailscale, media goes over UDP in packets sized for its 1280-byte MTU (4 ms of audio each), with sequence numbers, retransmission requests and clock-offset estimates. Control goes over TCP. Both ends dial out, so a stateful firewall on either side opens on its own.
- **Playout.** An adaptive buffer sized from measured lateness grows at once on a late packet and shrinks slowly in quiet passages, so the change isn't heard.
- **Discovery and trust.** Nearby and Tailscale are separate. A Nearby pairing needs approval on both screens. Over Tailscale, computers find each other through the local client and only accept peers owned by the same user. Each service pins its peers' keys.
- **Surfaces.** The Mac app (SwiftUI), the Windows tray (Tauri 2, plain JavaScript) and the CLI are clients of one local HTTP API on `127.0.0.1:47312`, guarded by a bearer token in the user's data folder. None of them links the audio engine.

| Path | What it is |
|---|---|
| `crates/audio-engine` | Playout, adaptive buffer, drift policy, stats |
| `crates/audio-transport` | Packets, sequencing, retransmission, clock offset |
| `crates/backend-mac`, `crates/backend-windows` | Capture, render and per-app mute |
| `crates/route-control` | Routing model, rules, discovery, peers, local API |
| `crates/audio-routed` | The sound service |
| `crates/audio-route` | The CLI |
| `bridge/net/link` | The Nearby helper: discovery, pairing and the WireGuard link (Go) |
| `crates/audio-harness` | A silent test instrument that proves delay, gaps and bit-exactness with generated signals |
| `apps/mac-menubar`, `apps/windows-tray` | The two apps |

## Data and privacy

Audio goes only to a computer you paired or one on your own tailnet, and it's encrypted either way. There is no account, server or telemetry. Settings, the API token and peer keys stay in `~/Library/Application Support/any-app-any-speaker` on the Mac and `%APPDATA%\any-app-any-speaker` on Windows. The service listens on the tailnet address, on the local network when Nearby is on, and on loopback for its API.

## Limitations

- Tested on exactly two computers: one Mac and one Windows PC.
- On Wi-Fi in testing, Watch measured about 35 to 42 ms and Live about 31 to 40 ms from service to output, with a generated signal, so capture time isn't included. In that test rig the stream restarted a few times every two minutes, which a later build is meant to fix.
- L24 is the only codec. Opus and FLAC have a place in the code but aren't built.
- The Mac build is not notarized. An ad-hoc-signed build may need recording permission again after a rebuild. The Windows build is unsigned, so SmartScreen may warn.
- Apps that replay other apps' sound (system-wide equalizers, for example) can make a moved app play in both places. The menu names the app doing it.

## Credits

Parts of the audio engine and the WASAPI and Core Audio code are adapted from [AudioNet](https://github.com/mad-gamer26/AudioNet) (MIT). The Windows default-output calls follow the MIT-licensed EarTrumpet 2.3.0.0 tag. See `THIRD_PARTY.md`.

## Why this is public

Any App, Any Speaker is personal software. I built it with AI coding agents for my own use: to play any app on one of my computers through the speakers or headphones of another, without moving the whole system's sound. I'm publishing it because there's no reason not to.

Consider it a courtesy. If you, or an agent working for you, are building something similar, there may be something useful here. It isn't supported, and I won't be testing it on other setups or promising fixes. The tokens have been spent; this is me giving some back.

An AI model drafted this README from the code.

## Licence

MIT. See `LICENSE`.

Keywords: per-app audio routing, network audio, audio over Tailscale, WireGuard, local network pairing, tailnet, stream app audio to another computer, Mac to Windows audio, Windows to Mac audio, Core Audio process tap, CATapDescription, WASAPI process loopback, AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, L24, lossless PCM over UDP, jitter buffer, adaptive playout, clock drift correction, low-latency audio over Wi-Fi, menu bar app, SwiftUI, Tauri 2, Rust, default output device, IPolicyConfig, SonoBus alternative, AirPlay alternative, multi-room audio
