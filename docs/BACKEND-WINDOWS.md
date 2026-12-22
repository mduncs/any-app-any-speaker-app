# Windows backend: measured status, 2026-11-06

`WindowsBackend::new()` implements `audio_types::Backend`, including `Backend::take_errors`. W1 now uses journaled per-app default-output routing instead of session mute. It preserves capture, but **an existing WASAPI stream did not move live on this PC**. Reopening the helper's stream applied the change. Do not promise immediate local suppression or immediate local fallback for arbitrary apps.

## Local suppression and restoration

`capture_stream(App(...), CaptureOptions { mute_locally: true })` chooses an `is_virtual` render endpoint, preferring Steam Streaming Speakers. It sets the executable's per-app output for console, multimedia, and communications roles with `IAudioPolicyConfigFactory::SetPersistedDefaultAudioEndpoint`. The earlier raw values are preserved separately for each role, including an empty value meaning system default. No system default, endpoint volume, endpoint mute, driver, or registry interface is changed.

Executable roots and descendants with audio sessions are discovered approximately every 200 ms. New audio children can therefore open a physical stream before discovery. Explicit-device/exclusive-mode apps, protected processes, packaged apps, and arbitrary real apps were not proven. Already-open streams may stay on their previous endpoint until the app reacts to the change, reopens playback, or restarts. If an active session remains elsewhere, `take_errors` emits: "This app still has audio open on its previous output and may still also be playing on this PC. Reopen playback or restart the app to use the virtual output."

With no virtual output, capture continues without local suppression and queues: "No virtual output is available. This app is still also playing on this PC." Virtual selection is name-based as in the predecessor; endpoints classified virtual can themselves feed another destination, so classification is not a universal acoustic-silence guarantee. Steam Streaming Speakers is the only tested virtual output.

Overlapping capture leases share original endpoint settings. The final capture drop restores them. Backend drop restores endpoint and explicit app mixer changes. An orderly daemon must drop its streams/backend. `process::exit`, forced termination, and crashes skip destructors.

**Restoring the persisted preference also does not force an existing virtual stream back to speakers.** A helper stream needed reopening when moving to the virtual endpoint; immediate reverse movement is not promised. Users may need to reopen playback/restart the app after ending a route or recovering a crash. Capturing an already-muted session still produces zeros: the route no longer creates a session mute, but it does not override a user's existing mute or volume.

## Recovery journal

Every endpoint-role, session-mute, or session-volume mutation is preceded by an immutable undo record under `%APPDATA%\any-app-any-speaker\windows-undo-<pid>-<timestamp>\`. Records contain executable identity, earlier value, and either role/PID or persistent session identifier/endpoint. A `.pending` file is fully written and `sync_all` completes before rename to `.json`; Windows is changed only after this returns. Incomplete staging files can be ignored because the setting has not changed. New dependencies are `serde`/`serde_json` and `windows-link` (already a Windows binding dependency), all permissively licensed; no build script was added.

An exclusive `owner.lock` file handle prevents recovery from touching another live backend's journal. A successful restoration removes its undo record; failures retain it and surface an error. This is a process-crash journal, not a tested power-loss or disk-corruption guarantee. It records undo values, not application audio buffers.

`WindowsBackend::new()` recovers abandoned records before accepting work. The daemon can also call `backend.recover()?`, which returns the number still pending. Automatic recovery scans run every 30 seconds, independently of the 200 ms session refresh. Empty abandoned directories and incomplete staging files are removed; empty current directories are removed on orderly drop. Recovery verifies executable identity rather than trusting a reused PID. Numeric `app-<version>` directory segments are removed from app identities, including identities read from old journals and persistent session keys. The actual executable path remains available for file-description display names.

If an executable has exited, endpoint recovery waits for a live process of that executable. Mixer recovery waits for its matching persistent session on the original endpoint. Already-original persisted mute, volume and endpoint values finish their records without calling a setter, including when an expired session can still expose its original value. Missing sessions or failed restores retain records and emit a notice once per record per backend lifetime. Unreadable/corrupt journals still return an error. Recovery cannot promise to fix settings for an absent, unqueryable session, or prevent an app's first stream from opening before discovery. Existing stream placement is not repaired by merely restoring the preference.

The helper crash proof exited abruptly with code 23 while its render stream remained alive. All three roles remained pointed at Steam and both enumerated endpoint sessions stayed `(muted, 0.25)`. Starting a new production backend restored all role values to empty/system-default and both sessions to `(unmuted, 1.0)`, with `recover() == 0`. Closed-app/new-session recovery is not yet a hardware proof.

## Capture, render, and exclusions

The predecessor's WASAPI process-tree capture, native own-tree exclusion, bounded queues, timestamp alignment, shared-mode f32 render, MMCSS Pro Audio, output/session listing, and change callbacks remain. Capture is the 48 kHz stereo Windows process-loopback mix. Packet sample order stays contiguous under gradual QPC/sample divergence: the clock mapping and timeline pacing rebase on each packet, without adding, dropping or changing samples. Only a sudden phase change above 480 frames counts as a timestamp gap. The regression covers six simulated hours at each of ±20 ppm (zero jumps), followed by a genuine 50 ms jump (reported).

`OutputInfo.channels` comes from the native device format. Render opens that exact f32 format when its rate and channel count match the requested format, rejecting mismatches rather than silently converting. The daemon supplies the native channel count and owns any visible channel mapping. `DigitalSilence` zeros the final device buffer and submits `AUDCLNT_BUFFERFLAGS_SILENT`.

A nonempty `EverythingExcept` list is always refused, including with all features (W4). Native `EverythingExcept([])` remains available, excluding the router's process tree. Requesting local suppression for that machine-wide capture leaves playback alone and queues a notice to route apps individually. `experimental-local-mute` is retained as a compatibility no-op; it no longer enables session-mute capture. The selected-capture diagnostic code remains internal and inaccessible through the public backend for extra exclusions.

`CaptureOptions.exclude` is checked against normalized executable identities. Per-app capture refuses an excluded tree member (even without an audio session) or an unidentified member when exclusions are present. The tree is checked before activation, by the discovery watcher, and after draining packets before each delivery pass. A detected violation stops the capture, reports `BackendError::App`, and prevents reads of its queued audio. Machine-wide capture with any options exclusions is refused. Windows supplies tree capture rather than an atomic tree-minus-app filter; process snapshots cannot prove absence of a child that starts and exits entirely between snapshots. This race is untested, so this is not a kernel-enforced isolation claim.

Capture and render worker failures carry the affected app/output ID. Per-app mixer failures carry the app ID; recovery deferrals are notices. Capture drop allows at most a 50 ms worker grace and a 50 ms mixer-release wait, excluding OS scheduling delays. A stalled worker is detached with its owned resources; restoration stays queued on the control MTA. Activation can still take up to 10 seconds on that worker, and local restoration can complete after drop returns. Backend drop still waits for final restoration.

Stream failures and plain-word notices share the bounded `take_errors` queue. The daemon must drain it. Some entries describe continued local playback rather than a stopped capture. No new UI policy was invented here; see the worker's decisions for the lead.

## Silent proof on Windows build 26200

Run only the ordered helper probe:

```powershell
cargo test -p backend-windows --all-features
cargo clippy -p backend-windows --all-features --all-targets -- -D warnings
cargo run -p backend-windows --features test-support --bin windows-route-probe
# Read-only listing, without recovery/mutation:
cargo run -p backend-windows --features test-support --bin windows-probe
```

`windows-route-probe` creates a separately named helper, never targets a real app, and follows this order:

1. Set the helper's per-app default to Steam before opening its default stream, enforced with `DigitalSilence`. Session enumeration proves an active Steam session and no active physical session. Failure stops the probe before any signal.
2. After that proof, resolve the per-app default again and require its ID to equal Steam. Reopen that explicitly addressed endpoint through the test-only boundary and capture the helper by process loopback. The deterministic L24 signal peaks at 512 / 2^23, **-84.29 dBFS**, below -80. The final test boundary suppresses any nonfinite or over-level buffer. All **96,000 samples** matched bit-for-bit; zero overrun frames. One glitch was counted around the deliberately closed/reopened render stream; this is not a zero-glitch/latency proof. Session enumeration again showed the helper only active on Steam.
3. Open a zero-only stream on the physical default, then change the per-app default to Steam. After one second the active session was still physical. Close/reopen applied Steam. No signal was attempted during the physical/live-move case. Inactive sessions may remain listed on the previous endpoint; only active placement indicates the current stream.
4. Check raw role-value restoration, final capture drop, backend drop (policy and mixer), an abrupt child-process exit, and next-backend-start recovery with the same helper. Helper handles/PIDs only are stopped. No system/default/endpoint settings or real apps are touched.

Eighteen focused tests now also cover drift versus sudden gaps, Private membership and stopped-capture backlog refusal, normalized legacy journals, expired-session no-write recovery, directory cleanup, scoped asynchronous failures and stalled worker/control release. Default and all-feature builds are supported. The current isolated-journal repeat of `windows-route-probe` matched 96,000 samples with zero mismatches and overruns; two glitches were reported by this probe, which deliberately reopens streams. Capture/backend drop and abrupt-exit startup recovery passed with `pending=0`. Nonzero samples went exclusively to the explicitly addressed Steam endpoint at −84.29 dBFS. No real app settings were changed.

Real non-Windows compilation, unplug/default-change hardware events, closed-app recovery timing, real-app live moves, multichannel outputs, other sample rates/formats, multiple simultaneous nonzero sources, hardware drift, and end-to-end profile ceilings remain unproven. The unchanged 30 ms alignment buffer already exceeds Live's 25 ms ceiling. The earlier proof's desktop was unlocked; the current worker keeps D: above the required 10 GB floor.

The interface activated successfully on build 26200 using the 21H2+ IID `ab3d4648-e242-459f-b02f-541c70306324`; the older IID is a fallback, untested here. ABI/endpoint packing was adapted from the plain-MIT **EarTrumpet 2.3.0.0 tag**, with its notice retained. Current master has additional licensing restrictions and was not copied. Primary references: [21H2 ABI](https://github.com/File-New-Project/EarTrumpet/blob/2.3.0.0/EarTrumpet/Interop/MMDeviceAPI/IAudioPolicyConfigFactoryVariantFor21H2.cs), [endpoint packing](https://github.com/File-New-Project/EarTrumpet/blob/2.3.0.0/EarTrumpet/DataModel/WindowsAudio/Internal/AudioPolicyConfigService.cs), [tag license](https://github.com/File-New-Project/EarTrumpet/blob/2.3.0.0/LICENSE), and Microsoft's [application loopback sample](https://learn.microsoft.com/en-us/samples/microsoft/windows-classic-samples/applicationloopbackaudio-sample/).
