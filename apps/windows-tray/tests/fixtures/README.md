# Captured API data

Captured 2026-11-06 with `tests/capture-real.ps1`, using the daemon-2 release binary SHA-256 `1F73FF522A4C2697591B1375CD0349A23568979E8B5BD8383F7923BCB7433443`.

Two native Windows daemons used this PC's actual tailnet address, separate data directories and ports, and authenticated their control link. Only `test:music` was routed. No real app was routed, muted or changed. Neither process received `the audible switch`; the captured backend explicitly reports `digital_silence:true`. Capture traffic was one stereo L24 stream, below 10 Mbit/s. The initial single-daemon inventory and levels were also read through `ops/windows/daemon-proof.ps1` before starting the pair.

`inventory.json` precedes routing. `state.json`, `levels.json` and `receiver-levels.json` are active-route responses after eight seconds. `private-refusal.json` is the actual refusal after marking only the synthetic app Private. `offline.json` follows termination of the exact destination child process. These JSON replies are unmodified. Swift bundles identical copies of state/levels in `Sources/AudioRouteClient/RealData`.

This was data collection, not a quality acceptance run. The capture records a forced correction, `bit_exact:false`, and startup underruns; no incident/concealment occurred. Tests inject one separately labelled incident case to check wording. The API supplies elapsed monotonic stream timestamps, so the UI never pretends they are wall-clock times or attributes lateness to a specific network fault.

`live-inventory-surfaces-4.json` is a read-only `/state` reply from the running daemon-3 native proof at loopback port 51412 on 2026-11-06. No process, route or app was changed to obtain it. The backend reports `Unity Editor` and `sbb`; the client preserves those strings exactly and filters the daemon executable. The separate live-inventory screenshots replay this reply. Main snapshots continue using the original captured pair above, so the before/after comparison uses identical data.
