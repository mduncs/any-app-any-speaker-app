# Network audio quality and codecs: Mac mini to Windows PC (SonoBus 1.7.2)

Researched 2026-10-29. Items marked **unconfirmed** could not be checked against a primary source.

## Findings

1. **PCM is the only bit-exact path, and only if every hop is.** SonoBus offers PCM at 16/24/32-bit. Its transport is uncompressed. BlackHole is 32-bit float, which holds 24-bit integer audio exactly (per the BlackHole FAQ), so 24-bit PCM from BlackHole is lossless. Any volume control, EQ (iQualize), sample-rate mismatch or Windows mixer step breaks bit-exactness.
2. **Windows shared mode always goes through the mixer.** Microsoft says shared-mode streams must use the endpoint's current mix format, and exclusive mode is the only route to a custom format or bit-exact output. Microsoft's IAudioClient3 note recommends evaluating low-period shared mode first "unless you have a hard requirement for bit-exact output or custom sample rates." Enhancements (Loudness Equalization, Room Correction, etc.) are per-device APO effects; set them to Off.
3. **Opus at 96/128/256 kbps per channel is well above the transparency threshold in practice.** Opus developer Jean-Marc Valin wrote in 2017 that Opus, AAC and Vorbis at 128 kb/s are "so close to transparent" that tests cannot separate them. No 2024 or 2025 Hydrogenaudio result at these rates was found. Opus 256 kbps is effectively indistinguishable from PCM for music; this is a judgement, not a measured result.
4. **Opus 1.5 ML features are off by default and SonoBus 1.7.2 does not appear to use them.** Deep PLC, DRED, LACE and NoLACE each need a build flag (`--enable-deep-plc`, `--enable-dred`, `--enable-osce`), and "all new ML-based features are disabled by default in Opus 1.5." Nothing in the 1.7.x release notes mentions Opus, PCM or codec changes. SonoBus's bundled Opus version is **unconfirmed**.
5. **No other codec is confirmed.** SonoBus offers only PCM and Opus. AOO's own page says only PCM and Opus are implemented, and it describes a codec plugin API for registering codecs. FLAC, LC3, AAC and aptX support are **unconfirmed/absent** in the sources read. Adding a codec means implementing the AOO codec plugin interface in the AOO library and rebuilding SonoBus from source. That is a C++ project, not a config change.
6. **Lossless PCM is practical on 5 GHz Wi-Fi.** Stereo 24-bit/48 kHz is about 2.3 Mbps, far below the link rate. The real risk is Wi-Fi jitter and retransmits, which the SonoBus jitter buffer must absorb. Latency numbers for SonoBus were not found in primary sources; treat any figure as **unconfirmed**.

## Format table (stereo, 48 kHz)

| Format | Bitrate (total) | Lossless | Latency | Notes |
|---|---|---|---|---|
| PCM 16-bit | 1.54 Mbps | Yes (only if source is 16-bit) | Low; not published | Too few bits for 24-bit sources |
| PCM 24-bit | 2.30 Mbps | Yes (for 24-bit integer content) | Low; not published | Recommended bit-exact choice |
| PCM 32-bit | 3.07 Mbps | Yes | Low; not published | Matches BlackHole's float format |
| Opus 256 kbps/ch | 512 kbps | No (near-transparent) | Low; not published | Best lossy option |
| Opus 128 kbps/ch | 256 kbps | No (likely transparent) | Low; not published | Good default |
| Opus 96 kbps/ch | 192 kbps | No (forum reports: not transparent on every sample; date unconfirmed) | Low; not published | Minimum acceptable |
| FLAC / LC3 / AAC / aptX | n/a | n/a | n/a | Not in SonoBus; would need an AOO codec plugin |

## Bit-perfect checklist

- **macOS:** BlackHole 2ch at unity volume (BlackHole has no volume control; set source app and Audio MIDI Setup to full). Skip iQualize for the lossless path. Match sample rate to 48 kHz in Audio MIDI Setup. Apps resample 44.1 kHz sources to the device rate, so a 44.1 kHz path needs the device set to 44.1 kHz on both ends (SonoBus support for this is **unconfirmed**).
- **Windows:** Playback device format set to 24-bit 48 kHz. Enhancements off. Exclusive mode, if SonoBus's output supports it (**unconfirmed**; SonoBus lists DirectSound and WASAPI). Otherwise shared mode will resample to the mix format.

## Sources

- SonoBus README (github.com/sonosaurus/sonobus), read 2026-10-29. Lists PCM 16/24/32-bit and Opus 16–256 kbps per channel. No version or date shown.
- SonoBus releases (github.com/sonosaurus/sonobus/releases), read 2026-10-29. 1.7.2 is latest (11 Dec; year not shown on page). Release notes for 1.7.0–1.7.2 do not mention codecs.
- AOO fork (github.com/essej/aoo), read 2026-10-29. Says only PCM and Opus implemented; plugin API for codecs; page dates 2014–2020.
- Opus 1.5 demo page (opus-codec.org/demo/opus-1.5), dated 2024-03-04. ML feature flags and defaults.
- Opus 1.5 release notes (opus-codec.org/release/stable/2024/03/04/libopus-1_5.html), dated 2024-03-04.
- Xiph Opus list, Valin 2017 email (lists.xiph.org/pipermail/opus/2017-September/003960.html). Old; treat as dated.
- Microsoft, Exclusive-Mode Streams (learn.microsoft.com/en-us/windows/win32/coreaudio/exclusive-mode-streams), updated 2026-07-17.
- BlackHole (github.com/ExistentialAudio/BlackHole), read 2026-10-29. 32-bit float, sample rates, no volume control.
- Hydrogenaudio forum (hydrogenaudio.org/index.php/topic,109703.0.html), date unconfirmed (likely older than 2023). Opus 96 kbps anecdotes; not a controlled 2024+ test.
