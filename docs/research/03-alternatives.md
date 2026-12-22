# Mac and Windows LAN audio alternatives to SonoBus 1.7.2

Checked 2026-10-29. "Unconfirmed" means the source did not show it. GitHub release pages list day and month only, so years were taken from asset timestamps or secondary sources where noted.

| Tool | OS (Mac / Win) | LAN latency | Codec | Cost / licence | Latest release | Mac output device? |
|---|---|---|---|---|---|---|
| **SonoBus 1.7.2** (baseline) | Yes / Yes | Not measured here | Opus or PCM | Free, GPL-3.0 | 1.7.2, 11 Dec (year unconfirmed, likely 2023) | Yes, via BlackHole |
| **JackTrip 3.0.1** | Unconfirmed on site | Unconfirmed | Unconfirmed | Unconfirmed | 3.0.1, 30 Aug 2026 (GitHub) | No, needs a JACK bridge |
| **Roc Toolkit 0.4.0** | Unconfirmed (no binaries shown) | Not stated | Uncompressed plus FEC (scheme unconfirmed) | MPL-2.0, free | 0.4.0, 14 Jun 2024 (GitHub) | No, needs a virtual device |
| **Snapcast 0.35.0** | Client on Win; Mac unconfirmed | Default buffer 80 ms (ALSA) or 100 ms (Pulse), not end-to-end | PCM, FLAC, Vorbis, Opus | GPL-3.0, free | 0.35.0, 10 Mar 2026 (asset date) | No, needs BlackHole as input |
| **VBAN** (Voicemeeter Potato on Win, VBAN Receptor / Talkie on Mac) | Yes / Yes | Unconfirmed | PCM | Potato and Receptor prices unconfirmed; Talkie free | Potato: no 2026 build confirmed | Yes, via VB-Cable |
| **Scream 4.0** (Win driver) | No Mac driver; Roar is unconfirmed | Not measured | PCM multicast | Free | 4.0, 17 Sep (year unconfirmed) | No |
| **Merging RAVENNA/AES67 VAD** | Yes / Win unconfirmed | Spec lists 1 ms, 48 samples | PCM | 15-day trial, then key for non-Merging devices; price unconfirmed | Guides dated 2024 | Yes (system device) |
| **AES67 Linux daemon / RAVENNAKIT** | Linux only / SDK for Mac and Win | Not stated | PCM | Open source (daemon); SDK licence unconfirmed | Daemon last push 7 Apr 2026 | No (daemon); SDK is not an end-user tool |
| **Dante Via** | Yes / Yes | Not measured | Uncompressed Dante | $49.95 at launch; current price unconfirmed (one source says free on Mac) | v1.4.1.3, 19 May 2026 (secondary tracker) | Yes, virtual device |
| **AirPlay 2 to Win receiver** (AirPlayServer, AirServer) | Mac sends natively / Win receives | Not measured; AirPlay is typically seconds, unconfirmed | AAC (lossy) | AirPlayServer free; AirServer price unconfirmed | uxplay-windows 4 May 2026 (secondary) | Yes, as an AirPlay output |
| **NDI Audio (NDI Tools 6.0.1)** | Yes / Yes | Vendor claims near-zero; not measured | Unconfirmed | Free NDI Tools; SDK licence unconfirmed | 6.0.1 (date unconfirmed) | Unconfirmed |
| **Airfoil (Rogue Amoeba)** | Mac source / Win receiver (Satellite) | Not stated | Not stated | Mac licence $29 in 2016, current price unconfirmed; Win Satellite free | Satellite Win 5.7.1, Jan 2020 (stale) | Yes (Mac output); Win sender discontinued |

## Findings

1. Nothing checked beats SonoBus on the stated goal (free, both directions, pick an output device on the Mac). Dante Via and the Merging VAD are the closest, but both cost money and the Merging VAD's Windows side is unconfirmed.
2. Latency is the weakest part of the evidence. Only Snapcast (buffer defaults) and the Merging spec (1 ms) gave numbers, and neither is a measured end-to-end figure on a home LAN. Real latency would need testing on md's network.
3. Lossless options are PCM-based: Scream, VBAN, Merging VAD, Snapcast PCM and SonoBus PCM mode. SonoBus Opus is lossy, so the switch to a PCM tool would only help if quality matters more than latency.
4. Maintenance: JackTrip (Aug 2026) and Snapcast (Mar 2026) look most active. Roc (Jun 2024), SonoBus (Dec 2023 likely) and Scream (year unconfirmed) are older. Anything before 2023 would be flagged, but none of these qualify.
5. Not checked: Roar (Scream's Mac port) and the JackTrip licence and codec details (the JackTrip site redirected and was not followed).

## Sources

- SonoBus releases, GitHub, https://github.com/essej/sonobus/releases (fetched 2026-10-29; dates without year)
- SonoBus repo, gittrend, https://gittrend.io/repo/sonosaurus/sonobus (last push Dec 2023, secondary)
- JackTrip releases, GitHub, https://github.com/jacktrip/jacktrip/releases (fetched 2026-10-29; 3.0.1 dated 30 Aug 2026)
- Roc Toolkit repo, GitHub, https://github.com/roc-streaming/roc-toolkit (fetched 2026-10-29; MPL-2.0; no latency figure)
- Roc Toolkit releases, GitHub, https://github.com/roc-streaming/roc-toolkit/releases (v0.4.0, 14 Jun 2024)
- Snapcast releases, GitHub, https://github.com/snapcast/snapcast/releases (v0.35.0, 10 Mar; Windows client via vc_redist)
- Snapcast repo, GitHub, https://github.com/badaix/snapcast (codecs, buffer defaults, GPL-3.0; 2026-10-29)
- VBAN and VB-Audio, https://vb-audio.com/Voicemeeter/vban.htm (search result, 2026-10-29)
- VB-Audio newsletter, Oct 2024 and Nov 2025, https://shop.vb-audio.com/content/6-latest-vb-audio-newletters (search result)
- Scream releases, GitHub, https://github.com/duncanthrax/scream/releases (4.0, 17 Sep; year unconfirmed)
- Merging RAVENNA/AES67 VAD, https://merging.com/products/aes67-vad and VAD guide (copyright 2024), https://www.merging.com/uploads/assets/Installers/VAD/3.4.0/RAVENNA-AES67%20Virtual%20Audio%20Device%20Guide.pdf
- aes67-linux-daemon, https://gittrend.io/repo/bondagit/aes67-linux-daemon (last push 7 Apr 2026, secondary)
- RAVENNAKIT, https://marketplace.juce.com/products/ravennakit (search result)
- Dante Via pricing, https://equipboard.com/items/dante-via; https://www.tvtechnology.com/equipment/audinates-dante-via-now-available (launch, $49.95, possibly outdated); version tracker v1.4.1.3, 19 May 2026 (secondary)
- AirPlayServer, https://github.com/xenos1337/AirPlayServer; uxplay-windows (secondary, 4 May 2026)
- NDI Tools, https://docs.ndi.video/all/using-ndi/ndi-tools (search result, 2026-10-29)
- Airfoil for Windows (discontinued), https://www.rogueamoeba.com/airfoil/windows/ (fetched 2026-10-29)
- Airfoil Satellite, https://rogueamoeba.com/airfoil/satellite/windows/ (5.7.1, Jan 2020) and https://rogueamoeba.com/airfoil/satellite/mac (5.12.4, 11 Dec 2024)
