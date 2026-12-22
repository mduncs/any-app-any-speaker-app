# Silent audio harness

Build with `cargo build --release -p audio-harness` (Rust 1.91+). Default commands
open no device and make no sound. JSON and the console say PASS or FAIL; exit 1
means a failed measurement, exit 2 means invalid input or I/O. An explained
ceiling miss still fails, including on a known busy network.

## Reproducible simulation

```powershell
$harness = Join-Path $env:CARGO_TARGET_DIR 'release/audio-harness.exe'
& $harness sim --profile listen --seconds 3600 --ppm 20 --preset quiet --signal music --out quiet-plus20.local.json
& $harness sim --profile listen --seconds 3600 --ppm -20 --preset wifi-busy --startup-ms 700 --signal music --out busy-minus20.local.json
python crates/audio-harness/scripts/soak.py
```

The script runs all three profiles, both presets, and ±5/20/50/200 ppm for an
hour each, with two CPU workers and no network or devices. JSON, logs, binary
SHA-256 and `summary.json` go under `$CARGO_TARGET_DIR/matrix`. `--seconds N`
shortens diagnostics; `--resume` reuses complete cases only when binary hash and
duration match. The default seed is 1094800177.

CLI defaults inject no loss, reorder or independent spikes. On `quiet`, add
`--loss 0.01 --reorder 0.05 --spike-ms 150` for the previous independent-fault
case. Loss affects originals, NACKs and resends. `quiet` has 4–12 ms one-way
delay. `wifi-busy` has 13–21 ms base delay, correlated 180 ms stalls over about
a quarter of the run, and a rarer 600 ms stall every 33.3 seconds. Its percentile
shape approximates the observed 17/167/292/579/620 ms p50/p95/p99/p99.9/max;
it is synthetic, not a replay of captured packets.

Engine defaults are **700/16/12 ms** for Listen/Watch/Live (Watch and Live start low and grow at once on a late original, latency-8). Listen's target
never falls below 500 ms, including an explicit smaller `--startup-ms` (valid
values below 500 are clamped). Watch and Live keep their ordinary rules.
Listen's ceiling verdict uses `required_ms`, not a held safe startup: a calm
network requiring 310 ms while holding 700 ms passes the ceiling; a measured
585 ms requirement fails. Actual latency is still reported separately.
The matrix's explicit `--startup-ms 700` now matches the default.

`--signal music` is default: indexed L24 tones, sweeps and shaped noise without
silent or quiet passages. `gaps` supplies one second of exact zeros every ten
seconds. `quiet` supplies quiet passages every three minutes. Diagnostic `tone`
and `sweep` are also accepted. UDP ends must use the same signal and seed.
The verifier regenerates source samples independently of the sender.

## What a verdict checks

- Every Listen/Watch sample outside a logged crossfade or explicit concealment
  is bit-exact. Crossfades are reconstructed and checked too. Source continuity
  and final position expose drops and duplicates.
- Simulated correction sign and thresholds use known clock rate, output/source
  frame positions and target changes, with 12 ms phase tolerance. The engine's
  `depth_error_ms` is not evidence. Gross corrections cannot exceed 1.5× true
  drift plus target changes and 12 ms allowance. Net corrections must match
  drift within the hard-limit residual and that allowance. Reversing direction
  beyond the allowance fails. Disabling corrections at -200 ppm fails before
  the ceiling is missed.
- Non-silent corrections have a ten-second cooldown. A counted imminent-dropout
  exception is checked against independently observed source/packet positions.
  Forced correction continues toward the soft limit at that rate. Preference
  remains digital silence, quiet passage, then forced.
- Listen splices are at most 10 ms with a 10 ms raised-cosine crossfade; Watch
  uses at most 3 ms with a 3 ms fade. Waveform-difference search spans 50/15 ms.
  Lag and placement are both matched; the selected change stays within 75–100%
  of its bound to keep corrections rare. Fades span callbacks; insertion revisits
  retained history. Samples outside
  the crossfade stay bit-exact.
- Splice quality measures second-difference high-pass residual against the
  unmodified local floor, including entry, exit and callback boundaries.
  Energy ratio above 16 (12 dB) fails. Sustained tones/sweeps exercise the meter;
  injected boundary clicks fail. This is a regression guard, not a universal
  psychoacoustic guarantee or a listening assessment.
- Live uses a 64-tap Blackman-windowed sinc, 90% Nyquist cutoff, 2048 phases,
  and ±1000 ppm ratio bound. It is always marked not bit-exact. Spectral tests
  measure 1 kHz, 20 kHz and 23.9 kHz response at 48 kHz. Output verification
  uses independent source samples and the shared kernel; the spectral test
  separately measures the kernel rather than comparing it with itself.
- Concealment budgets: Listen zero, Watch zero (L1), Live one per completed
  minute. Live's 25 ms comparison is advisory (L2): it is reported, not failed. Independent concealed source ranges also enter
  the budget. Empty output, short sender, missed ceiling, sample/policy error,
  incomplete ring/device write or underrun fails.

```powershell
cargo test --release -p audio-engine -p audio-transport -p audio-harness -p backend-null
```

Tests preserve the real run's 41,424 inserted / 30,096 removed-frame regression:
that old correction total fails even when samples were otherwise verified.

## Mac → PC, one hour over the tailnet

Use md's actual Tailscale addresses; examples use `100.100.1.10` for Mac and
`100.100.1.20` for PC. The lead handles firewall rules. UDP 47311 must be free;
do not run alongside a daemon on that port. Rebuild both machines: timed NACK
and sender-timing control messages are new.

On the PC, first:

```powershell
cargo build --release -p audio-harness
& "$env:CARGO_TARGET_DIR/release/audio-harness.exe" receive --bind 100.100.1.20:47311 --peer 100.100.1.10:47311 --profile listen --seconds 3600 --out reports/mac-to-pc-listen.local.json
```

Within ten seconds, on the Mac, keeping builds and reports on Jupiter:

```sh
export CARGO_TARGET_DIR="$PWD/target"
cargo build --release -p audio-harness
"$CARGO_TARGET_DIR/release/audio-harness" send --bind 100.100.1.10:47311 --peer 100.100.1.20:47311 --profile listen --seconds 3600 --out mac-to-pc-send.local.json
```

Listen already starts at 700 ms. A busy link fails the ceiling when measured
lateness or a retained gap floor exceeds 500 ms. Any Listen concealment also
fails its zero-dropout budget. Inspect required and held delay, correction
budget, confidence and splice quality separately.
Repeat with Watch and Live to measure their limits honestly. Both ends must
request the same duration: End's frame total is compared with `--seconds`.

Both sockets send first, then exchange clock timestamps before audio. Wildcard
and raw-LAN addresses are refused. Datagrams are at most 1200 bytes. Originals
and resends share a 6 Mbit/s bucket, below the worker's 10 Mbit/s cap. NACK retries
wait at least max(12 ms, 1.5 times the engine's RTT estimate), with no attempt
count limit; retries stop when less than RTT + 2 ms remains before playout.
Timed NACKs carry receiver-clock playout deadlines. The sender deduplicates at
most 128 queued entries and refreshes a queued deadline when a retry extends it.
It expires a request only when its deadline cannot accommodate estimated
flight time (half the clock exchange's minimum RTT, plus 2 ms). Untimed legacy
NACKs are not serviced. Oversized UDP datagrams are ignored and counted.

## Engine-4 sender change and gap evidence

**The sender queue fix needs a Mac sender rebuild.** The previous 100 ms
queue-residence cutoff could discard useful resends with hundreds of
milliseconds left before playout. It is removed; only the deadline/flight-time
check expires a queued resend. A focused test covers 150 ms queued with 450 ms
still left. The old sender's 201 expirations combine both reasons, so that
report cannot establish how many came from queue age. No wire change is needed.
Receiver floors, logging and recovery work with the existing sender; they do
not depend on installing this fix tonight. The daemon must apply the same
queue policy if it has its own sender; this worker does not edit the daemon.

`stats.incidents` in harness JSON is the engine's ordered list of at most 64
contiguous concealed runs: the first and newest 63 are kept. `concealment_events`
counts all runs, including evicted ones. Each entry contains `id`, `stream_id`,
`output_time_ns` (the caller's monotonic clock), `output_frame`, `source_frame`,
`frames`, summed `nack_attempts` for affected packets at concealment, `target_ms`
the largest requested increment `growth_ms` before the cap, and the last
`rtt_ms` passed to `Engine::nacks` (zero if none). `packet_arrived`
means at least one packet from the run subsequently arrived;
`arrival_lateness_ms` is the maximum observed delay past that packet's playout
time, not capture age. False/null means no arrival observed, not proven
permanent loss. The log is aggregate per run, not a per-packet arrival trace;
evicted runs can no longer be updated. `concealment_floor_ms` is zero once its
hold expires.

Incident storage reserves 64 slots in `Engine::new`; append/eviction/updates do
not allocate log storage. Engine processing, stats cloning and JSON serialization
remain on a worker, away from the device callback. To surface this in Inspector,
the daemon needs to copy/serialize these additive `Stats` fields in its periodic
worker snapshot and expose them through its own API; no existing public engine
method signature changed.

A deterministic `--preset soak-stall --seconds 910 --ppm 0 --signal music`
uses 460 ms forward stalls at 600 and 900 seconds, four lost originals per
stall, and reverse NACK delays of 200-470 ms. Recovery RTT is 470 ms, while the
engine uses a 45 ms minimum RTT estimate. Some resends sent before their
sender-side deadline still arrive late. The first fault conceals; its late
arrival raises the target, and the same fault five minutes later recovers.
Run without extra `--loss`, `--reorder` or `--spike-ms` for this fitted case.
This tests a plausible mechanism, not a trace replay or proof of the old run's
exact packet history. A 460 ms stall plus slow recovery can exceed 700 ms;
p99.9 arrival lateness alone omits recovery time.

Recorded engine-4 commands, numbers and binary hash are in
[`engine-4-results.csv`](../crates/audio-harness/validation/engine-4-results.csv);
[`engine-4-stall.json`](../crates/audio-harness/validation/engine-4-stall.json)
contains the fitted run's complete gap evidence. The one-hour busy/quiet-passage
case deliberately starts at 500 ms and still fails its 35 concealed packets;
its target is checked against the 500 ms floor on every render.

The ten-minute lateness window removes individual old samples on each arrival;
it has no global reset at 600 seconds and cannot clear media packets. The
source-clock window likewise expires points individually. A focused boundary
test checks both across 600 seconds. In the real report the held target stayed
700 ms, reprimes were zero, and no correction occurred near the first gap
(the first was around 2987 seconds). The timing coincidence is not a periodic
buffer flush or a ten-minute playout reset.

## Local UDP and silent device handoff

Use two terminals, receiver first:

```powershell
& "$env:CARGO_TARGET_DIR/release/audio-harness.exe" receive --loopback --bind 127.0.0.1:47411 --peer 127.0.0.1:47412 --profile listen --seconds 120 --out reports/loop-listen.local.json
& "$env:CARGO_TARGET_DIR/release/audio-harness.exe" send --loopback --bind 127.0.0.1:47412 --peer 127.0.0.1:47411 --profile listen --seconds 120 --out reports/loop-listen-send.local.json
```

Repeat for Watch and Live. `scripts/loopback.ps1` treats every FAIL as failure,
including an explained ceiling miss. `--pace timer` is default. `--pace null
--ppm 200` uses the silent timer backend's RenderStream clock. Its queued
latency is reported separately from Listen's network requirement; Watch/Live
include it in the ceiling verdict. Listen starts at 700 ms and has a 500 ms
minimum; the null backend adds its 20 ms queue to measured latency.

Platform integrations call
`audio_harness::udp::run_receive_with_backend(config, &backend, &output_id)`
with an explicit endpoint. It unconditionally opens `Audibility::DigitalSilence`.
Rendered samples cross the SPSC ring and are verified at its consumer immediately
before the RenderStream write. That buffer is then filled with zeros and written.
Partial writes fail. This checks the harness handoff; OS/device internals remain
outside it except for backend counters. Engine-2 opened no physical endpoint.

`python crates/audio-harness/scripts/udp-checks.py` exercises the silent null
handoff, short-sender failure and peer-loss failure. Peer loss ends a run after
three seconds without audio and reports the concealed gap. The daemon owns
local fallback; this instrument does not promise gap-free fallback.

## Measurement limits

Clock fitting keeps one minimum-arrival point per second for ten minutes.
Widely separated pairs give a robust median slope. `clock_confidence_ppm` is
the slope interquartile spread, **not** a guaranteed confidence interval.
Scheduled source position follows that model plus target delay; instantaneous
queue depth never drives hybrid drift. Jitter percentiles are excess delay above
the lower envelope, rounded up to 1 ms over ten minutes. Duplicates and resends
cannot inflate them. The 99.9th percentile plus margin sizes the target, subject
to Listen's 500 ms minimum and retained gap floor. Listen may grow to 1500 ms, Watch to
200 ms, Live to 60 ms; unmet profile ceilings fail. Targets shrink slowly only
in quiet passages.

Each contiguous Listen concealment run raises the target by at least 100 ms.
If a missing packet later arrives, the same event's increase becomes
`max(100 ms, observed delay past concealed playout + 50 ms)`; only
the newly learned part is added to the current target, preserving increases
from other gaps without counting this event twice.
The resulting target is capped at 1500 ms and available capacity. The raised
floor remains in `required_ms` for ten minutes after the event/latest observed
arrival, even when the percentile adapts each second. The ceiling reason names
the gap, arrival delay (or no arrival observed), current target and Listen's
usual 500 ms limit. Growth uses existing silence/quiet/forced corrections and
rate limits; a changed target can take minutes to become actual extra delay.
Closely repeated faults can still conceal while that delay is being built.

Clock exchange uses the minimum RTT of 32 samples. Reports also give
p50/p95/p99/max RTT over those exchanges and p50/p95/p99/max sender wake-up
lateness over the run. Attribution describes what those measurements support;
receiver scheduling/path asymmetry remain unresolved. `negative_age_packets`
counts original packets whose estimated one-way age was negative, including
late originals; it is an offset-consistency diagnostic, not rejected packets,
network jitter or evidence of loss. The finite signed age only feeds this
counter in the engine: playout, NACK eligibility, lateness histograms and drift
use the local arrival/source timeline. Originals with negative ages remain
playable and bit-exact.

The minimum-RTT sample still assumes symmetric paths. A 5 ms outward / 45 ms
return clock exchange underestimates the remote offset by 20 ms; subsequent
15 ms audio can therefore show -5 ms age. Conversely, for the receiver's
PC-to-Mac clock request, congestion only on PC-to-Mac biases ages **up**, so that
congestion alone does not explain the real run's 335,570 negative ages (~37%).
The historical report lacks directional timestamps to identify their cause.
The shared clock offset also converts sender deadlines and estimates reported
latency, whose one-way accuracy remains limited by asymmetry. Do not interpret
the age counter as a reason to discard audio or change the playout clock.

Send/receive threads request Windows MMCSS Pro Audio or macOS Mach time
constraints without prompting; `realtime_thread` reports success and previous
scheduling is restored on exit. The Mac path still needs execution on the Mac.
API references: [Windows MMCSS](https://learn.microsoft.com/en-us/windows/win32/api/avrt/nf-avrt-avsetmmthreadcharacteristicsw),
[Mach scheduling](https://developer.apple.com/library/archive/documentation/Darwin/Conceptual/KernelProgramming/scheduler/scheduler.html).

Mid-stream joins beyond capacity, stalled renderers and supervised sender
restarts re-prime and count source displacement. Verification does not silently
waive those jumps. A real Mac→PC soak and listening assessment remain the lead's
rerun; simulation alone is not audible-release proof.

## Engine-2 recorded PC results

The committed `crates/audio-harness/validation/engine-2-results.csv` contains all
48 one-hour cases and the actual binary SHA-256 for each. Listen/Watch results
are under `$CARGO_TARGET_DIR/hybrid-recheck/matrix`; Live results are under
`$CARGO_TARGET_DIR/recheck/matrix`. These separate builds allowed focused
corrections during validation; later hybrid changes do not enter Live's
continuous-resampling path. All 48 have zero verifier and splice-meter errors.

Quiet Listen and Watch pass all eight drift rates. Busy Listen has zero losses
and passes correction/quality checks, but its measured lateness requirement
exceeds the ceiling (startup alone no longer fails Listen). Busy Watch conceals
11,111–12,507 packets/hour and fails. Quiet
Live has zero loss but reaches 32.0–35.144 ms and fails its ceiling; busy Live
conceals 177,024–177,495 packets/hour and fails both budgets. These are failures,
not exceptions silently converted into passes. Listen uses five corrections/hour
at both signs of 20 ppm. Its clock estimate is within 0.065 ppm of the known
rate after an hour; that synthetic result does not imply this accuracy on a
real asymmetric path.
