# New network-audio projects, 2025–2026 (checked 2026-10-29)

Dates are from the GitHub API unless noted. "Unconfirmed" means I could not verify it.

## Projects

| Project | URL | First / latest release | OS | What is new | Licence | Maturity |
|---|---|---|---|---|---|---|
| AudioNet | https://github.com/mad-gamer26/AudioNet | created 2026-09-28; v1.0.0 2026-09-28; latest v1.2.5 2026-10-15 | Windows (full), Mac, Linux CLI, web; iPhone in TestFlight beta | Rust engine, Opus over RTP, per-packet encryption, loss concealment, adaptive playout buffer. README self-reports 67.6 ms end-to-end at a 40 ms buffer. Peer-to-peer, with a coordination server. | MIT | 6 stars, "early but working" per README |
| Virgil | https://github.com/Audbol/Virgil-Virtual-Soundcard | created 2026-10-07; v0.8.1 2026-10-16 | Windows (ASIO), macOS (Core Audio plugin), Linux | Virtual soundcard that joins a Dante network, built on the Inferno Dante stack. Dante-only, not peer-to-peer. | GPL-3.0 | 5 stars, very new |
| JackTrip 3.0 | https://github.com/jacktrip/jacktrip | 3.0.0-beta1 2026-03-20; 3.0.0 2026-04-26; latest 3.0.1 2026-08-30 | macOS (signed), Windows, Linux | Major 3.0 line: browser (WebRTC/WebTransport) clients, Qt GUI with "My Studios", DSCP EF marking, TLS-only signalling. | GitHub reports NOASSERTION; check LICENSE.md | 1,057 stars; project dates from 2015 |
| Jamulus 4.0 beta | https://github.com/jamulussoftware/jamulus | 4.0.0beta1–beta3; beta3 2026-08-31; stable r3_12_5 2026-08-31 | Windows, macOS, Linux | 4.0 is in beta. Hub-server design, not peer-to-peer. Changes include IPv6 sockets and an uncompressed audio option. | GitHub reports NOASSERTION | 1,141 stars; old project |
| WiFi Audio Streaming Desktop | https://github.com/marcomorosi06/WiFiAudioStreaming-Desktop | created 2025-08-30; v1.1 2026-07-22; v1.2 2026-08-21 | Desktop OS unconfirmed (Kotlin/Compose; AUR package exists) | PC audio to any LAN device, paired with an Android app. Latency not measured. | EUPL-1.2 | 589 stars |
| AudioStreamer | https://github.com/ShahidShaikh308/AudioStreamer | created 2026-09-26; v2.0.0 2026-10-18 | Windows to Android only | Windows service plus Android client. No Mac. | MIT | 0 stars |
| pcmlink | https://github.com/0xmch/pcmlink | created 2026-10-18 | Windows/Linux to Mac | Uncompressed PCM over RTP/L16 with no GUI. Tiny and CLI-only. | MIT | 0 stars, no releases |
| Relay | https://github.com/Jpecamargo/relay | created 2026-10-16; v0.3.4 2026-10-29 | macOS and Windows | Keyboard, mouse and audio sharing. Audio is secondary. | None listed | 0 stars, very new |
| TankStream | https://github.com/totallytxnk/TankStream | created 2026-09-21 | Unconfirmed | WebRTC bridge for webcam and mic over a LAN. | None listed | 1 star, no releases |
| wz-phone | https://git.manko.yoga/manawenuz/wz-phone | Unconfirmed | Unconfirmed | Rust codec work: Opus DRED enabled on all profiles, with DRED recovery in the receive path. Only a commit history was readable. | Unconfirmed | Server returned 504 on check |

Not found: a 2025–2026 LC3-based LAN audio app, a 2026 Rust/WebRTC jam app, or a 2025–2026 Reddit, HN or KVR thread on this topic. Search coverage of those sites was poor.

## SonoBus and AOO status

- **SonoBus 1.7.2 is still the latest release.** It was published 2023-12-11 (GitHub API). 1.7.0 came out 2023-11-28 and 1.7.1 on 2023-11-30. There are no GitHub releases after 2023-12-11, and no 2.x or successor is announced.
- **Development is active on `develop`.** Commits run through 2026-07-21: Android 1.7.3 build work in March 2026, a JUCE 8 subrepo branch (`sono8good`) in April 2026, and an Android version bump on 2026-07-21. Repo `pushed_at` is 2026-09-04.
- **Open issues (about 195).** The 2026 Windows-related ones are a WASAPI loopback input (2026-03-25), "Connection was closed (10053)" (2026-07-25), and an android-1.7.3 build error on Fedora (2026-03 to 2026-07). I did not find a 2026 macOS-specific issue in the recent 30 open issues. Two issues came from older Linux crash reports.
- **AOO upstream.** The latest tag on git.iem.at is v2.0-pre4, dated 2024-10-11. The earlier pre-releases are v2.0-pre3 (2024-01) and v2.0-pre2 (2020). I found no 2025 or 2026 AOO tag. The README says v2.0 is not backwards compatible.
- **SonoBus's AOO.** SonoBus builds from a fork of older AOO (essej/AOO, last push 2026-05-09). Whether v2.0-pre4 changes anything SonoBus relies on is unconfirmed.

## Sources

- https://api.github.com/repos/essej/sonobus/releases (1.7.2 published 2023-12-11; checked 2026-10-29)
- https://api.github.com/repos/essej/sonobus (pushed 2026-09-04; 195 open issues)
- https://api.github.com/repos/essej/sonobus/commits?sha=develop (2026-03 to 2026-07 commits)
- https://api.github.com/repos/essej/sonobus/issues?state=open (issue dates 2026-02 to 2026-08)
- https://github.com/essej/AOO (README; fork notes)
- https://git.iem.at/api/v4/projects/aoo%2Faoo/releases (v2.0-pre4 2024-10-11)
- https://github.com/mad-gamer26/AudioNet (README; releases 2026-09-28 to 2026-10-15)
- https://github.com/Audbol/Virgil-Virtual-Soundcard (README; releases 2026-10-14 to 2026-10-16)
- https://github.com/teodly/inferno (created 2023-09-07; pushed 2026-09-08)
- https://api.github.com/repos/jacktrip/jacktrip/releases (3.0.0 2026-04-26; 3.0.1 2026-08-30)
- https://api.github.com/repos/jamulussoftware/jamulus/releases (r4_0_0beta3 and r3_12_5, 2026-08-31)
- https://github.com/marcomorosi06/WiFiAudioStreaming-Desktop (created 2025-08-30; releases to 2026-08-21)
- https://github.com/ShahidShaikh308/AudioStreamer, https://github.com/0xmch/pcmlink, https://github.com/Jpecamargo/relay, https://github.com/totallytxnk/TankStream (repo metadata 2026-09 to 2026-10)
- https://git.manko.yoga/manawenuz/wz-phone/commits (search snippet only; the server returned 504 on direct access)
- https://flathub.org/apps/net.sonobus.SonoBus (lists 1.7.2, "almost 3 years ago")
