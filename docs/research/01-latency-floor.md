# SonoBus / AOO Mac-to-PC latency floor on LAN

Researched 2026-10-29. Figures are one-way unless noted. Tags: [C] confirmed in a primary source, [S] secondary or user report, [U] unconfirmed.

## Latency stages (Mac sender to PC receiver)

| Stage | Typical | Best case | Knob | Tag |
|---|---|---|---|---|
| Mac capture block (BlackHole adds no driver latency) | 256 smp = 5.3 ms @48k | 64 smp = 1.3 ms | CoreAudio buffer size | C (guide), S (BlackHole claim) |
| PC WASAPI shared | ~10 ms engine period | ~10 ms (floor) | none | S (GStreamer dev note, 2018) |
| PC WASAPI exclusive | device period, 2–3.3 ms measured | 2–3 ms | exclusive mode; blocks other apps | S (one dev, 2018) |
| PC ASIO | U | U | ASIO buffer | U (no source found) |
| Opus send | +2.5 ms per end (120-smp minimum frame) | +5 ms total | compressed format | C (guide) |
| PCM send | 0 | 0 | PCM 16/24/32 | C (guide) |
| Receive jitter buffer | 18–20+ ms reported on Wi-Fi/mixed setups | low single digits on clean wired LAN | Auto, Initial Auto, Manual per user | C (mechanism), S (numbers) |
| LAN transit (Ethernet) | under 1 ms | under 1 ms | cabling | U (not measured) |
| Resampling | none if both at 48 kHz | 0 | sample rate | U (peers may differ; resampling path unconfirmed) |

## Findings

- The floor is set by the PC output buffer and the receive jitter buffer. Codec choice is a few ms. The Mac capture block at 64–256 samples adds 1–5 ms.
- The SonoBus user guide (undated, text says "today's (2020)") gives 40 ms one-way as the upper limit for music and 25 ms as "good enough". It says a buffer below 256 can crackle, 64 is common, and 120 smp is the compressed minimum frame.
- Jitter buffer modes: Auto grows when packets drop. Initial Auto tunes once and then holds. Manual set too low gives instant dropouts, so step up one or two notches from the minimum. Option-click on a reset button resets all users. The 1.7.0 release added Reset All Jitter Buffer (cmd/ctrl-J).
- Real reports:
  - Google Groups "Floating latency problems" (posts dated 3–5 Aug 2026): "With a jitter buffer at or above 18 ms the problem disappeared," at 42 ms ping. Problems were on Wi-Fi and mixed setups. [S, recent]
  - Jamulus discussion #1313 (Mar–Apr 2021): one user reports 15–20 ms overall on a Vancouver circuit with a 64-smp buffer. A SonoBus developer says the 2.5 ms Opus frame applies only when the native block is low, and that SonoBus needs larger jitter buffers "due to implementation issues." [S, 2021]
- Wi-Fi: the guide says Wi-Fi "always adds a lot of jitter, requiring increased buffer sizes" and strongly recommends Ethernet. The only 5 vs 2.4 GHz numbers found come from one Indonesian thesis: 2.3 ms jitter at 5 m on 5 GHz, and 37 ms jitter with 1.6% loss on 2.4 GHz at 30 m. Indicative only. [S, undated]
- AOO: the sink buffer is adjustable with no published ms defaults. The essej/aoo README calls its repo a fork "used ONLY for building SonoBus" and its docs are dated 2014–2020. Possibly outdated. [C, old]
- Opus: default 26.5 ms algorithmic delay (20 ms frame plus lookahead). Low-delay mode reaches 5 ms with 2.5 ms frames. Source: secondary (Wikipedia, AES paper). The per-mode split is unconfirmed against RFC 6716.
- SonoBus 1.7.2 (11 Dec, year not shown on the releases page): a font-slowdown fix. No latency or driver change in any 1.7.x note. [C]
- Not found: a SonoBus GitHub issue with latency numbers, any ASIO or DirectSound buffer figures, and any measured end-to-end LAN number for SonoBus.

## Suggested settings

- Listening and video (lip sync): PCM 24-bit, 48 kHz, 256 smp on both ends, Initial Auto jitter. Estimated total 15–30 ms [U]. Keep total audio delay under roughly 45 ms, since BT.1359 detectability runs about +45 / −125 ms (sign convention varies by source). ATSC IS-191 is stricter: audio may lead by at most 15 ms and lag by at most 45 ms.
- Musician minimum: PCM 16 or 24-bit, 64 smp on the Mac, WASAPI exclusive or ASIO at 64–128 smp on the PC, manual jitter at the lowest value with zero dropouts on wired LAN. Probable floor of about 10–15 ms one-way [U, unmeasured]. Test with a sustained stream, not one reading.
- Wired Ethernet for both machines is the single biggest factor after the buffer size.

## Sources

- SonoBus user guide, sonobus.net/sonobus_userguide.html (undated, text says 2020): https://sonobus.net/sonobus_userguide.html
- sonobus-users Google Group, "Floating latency problems" (Aug 2026): https://groups.google.com/g/sonobus-users/c/OhQzEqFomT8
- Jamulus discussion #1313, "Technical comparison with Sonobus" (Mar–Apr 2021, Jan 2022 comment): https://github.com/orgs/jamulussoftware/discussions/1313
- SonoBus releases (1.7.2, 11 Dec, year not shown): https://github.com/sonosaurus/sonobus/releases
- essej/sonobus README: https://github.com/essej/sonobus
- essej/aoo README (docs dated 2014–2020): https://github.com/essej/aoo
- Opus delay, Wikipedia (secondary): https://en.wikipedia.org/wiki/Opus_(audio_format)
- Opus delay, Valin et al. AES paper (secondary): https://ar5iv.arxiv.org/html/1602.04845
- WASAPI shared/exclusive numbers, GStreamer commit notes (2018, secondary): https://git.fasttube.de/FaSTTUBe/GST-Tensordecoder-ov_ep/commit/6ecbb7556a2f86976ca30442f4b4088999c403ad
- BASS WASAPI buffer docs (older): https://www.un4seen.com/doc/basswasapi/BASS_WASAPI_Init.html
- BlackHole, zero driver latency claim (secondary): https://github.com/ExistentialAudio/BlackHole
- Wi-Fi vs wired jitter thesis (undated, narrow setup): https://repository.ittelkom-pwt.ac.id/9053/2/Abstract%20%281%29.pdf
- BT.1359 and ATSC IS-191 lip sync, arXiv 2212.01686 (2022) and NTIA (undated): https://arxiv.org/pdf/2212.01686 , https://its.ntia.gov/publications/download/11-474.pdf
