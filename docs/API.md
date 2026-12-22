# Local daemon API v1

Base URL: `http://127.0.0.1:47312/v1`. JSON UTF-8. Surfaces are pure
clients; none links the engine. IDs are opaque strings, scoped by machine.
Use a JSON body rather than putting app paths in URLs.

## Authentication and storage

Every request (including SSE) sends `Authorization: Bearer <token>`. Read the
token from `api-token` in `%APPDATA%\any-app-any-speaker\` on Windows or
`~/Library/Application Support/any-app-any-speaker/` on macOS. The daemon creates
it on first launch; it persists across restarts. Never log or expose it. Local
API binds IPv4 loopback only. Host must be `127.0.0.1` or `localhost`,
optionally followed by a numeric port; other hosts receive 403. No browser CORS
access is enabled. Private changes are accepted only through the owning
machine's local API, never forwarded to another machine.
The same directory contains `state.json`. Test instances can choose a separate
`--data-dir`, `--api-port`, `--control-port`, `--media-port` and `--id`.

## Reads and events

| Method/path | Result |
| --- | --- |
| GET `/state` | Complete `State` below; primary surface bootstrap |
| GET `/status` | Same State (CLI convenience) |
| GET `/apps` | Array of App across all machines |
| GET `/outputs` | Array of Output across all machines |
| GET `/routes` | Array of Route |
| GET `/rules` | Rules |
| GET `/settings` | Settings |
| GET `/doctor` | Array of Problem, plain words suitable for display |
| GET `/levels` | Current meters and per-route status/stats, shape below; no persistence or revision changes |
| GET `/events` | `text/event-stream`; event `state`, id = revision, data = complete State |
| POST `/nearby` | Local only: `action` = `start`, `approve`, `cancel`, `resume` or `forget`. Approval also carries the current eight-digit `code` string, preserving leading zeros. |

Events send an initial snapshot, then snapshots on revision changes, plus
keepalive comments. Reconnect and replace the local model with the next full
snapshot; no replay or patch merge is required. `Last-Event-ID` may be sent,
but snapshots make it unnecessary. Revision is local to this daemon.

The local-only `nearby` snapshot has `phase`, `paired`, `available`, `tailscale`, nullable `peer` and `code`, and `message`. Do not log snapshots during comparison. Discovery and one-sided approval share no inventory or audio. `cancel` stops an exchange or disconnects a saved pair; `resume` rechecks the saved identity. `forget` discards local approval and this peer's routes. Input sends do not resume after disconnect. See [app setup](INSTALL.md).

`GET /levels` returns only the volatile view:

```json
{"apps":[{"machine_id":"pc","id":"app","is_playing":true,"level_left":0.2,"level_right":0.1}],"outputs":[{"machine_id":"pc","id":"default","level_left":0.2,"level_right":0.1}],"routes":[{"id":"route-id","state":"active","retry_after_ms":null,"stats":{"codec":"L24"}}]}
```

The Stats object has the fields described below. Local meters are read from the
engine when requested; peer meters and playback activity arrive about once a second.
`is_playing` is the backend's current activity fact, independent of meter level.
Route `retry_after_ms` is the remaining monotonic backoff duration in milliseconds,
rounded up, or null when no retry is pending. Peer countdowns use the last reported
remaining duration and count down locally; no wall-clock deadlines cross machines.
Older peers that omit it have no reported countdown. Poll at about
10 Hz **only while a window is open**; stop polling when it closes. Bootstrap and
structural changes still use State/SSE. Meters, playback activity, statistics
and retry countdowns never increment revisions and are never saved. Durable settings are coalesced
into writes at most about once per 300 ms; a failed save raises `storage_error`
and retains runtime truth. A successful runtime change can therefore be visible
before it is saved. Going home and peer loss are never rolled back.

## Writes

All writes return the resulting complete State. Errors use HTTP 400 (invalid
input or guard refusal), 401 (token missing/wrong), 404 (unknown object),
403 (non-loopback Host), 409 (peer unavailable), or 500 (engine failure), with
`{"error":{"code":"invalid_request","message":"Plain words."}}`.
Requests have a 1 MiB limit. Remote app changes are forwarded to its owning
daemon over the authenticated control link; successful replies reflect the
owner's acknowledgement. This is not a cloud service.

| Method/path | JSON body | Effect |
| --- | --- | --- |
| POST `/route` | `{"machine_id":"source","app_id":"app","destination_machine_id":"peer","output_id":"out","profile":"listen"}` | Add destination; omitted output selects default; omitted profile uses remembered app profile |
| POST `/unroute` | `{"machine_id":"source","app_id":"app","destination_machine_id":"peer","output_id":"out"}` | Remove matching destination; omitted destination removes all, restoring home |
| POST `/bring-here` | `{"machine_id":"<this machine>"}` | Move apps here; returns complete State plus top-level `notice` in plain words; partial success is normal |
| POST `/app` | `{"machine_id":"source","app_id":"app","volume":0.8,"muted":false,"private":false,"profile":"watch"}` | Change supplied fields only; volume linear 0..1; Private changes require this owning machine; setting private removes remote destinations |
| POST `/rules` | Any subset of Rules fields | Update switches; feedback_guard must remain true |
| POST `/settings` | Any subset of Settings fields | Update switches; disabled pauses remote routes with local fallback |
| POST `/forget-peer` | `{"machine_id":"peer"}` | Local-only trusted-key repair after checking a changed daemon identity; closes the existing link before removing only that pin |
| POST `/permission` | `{}` or empty | Local only: explicitly request capture permission, then return State with the current permission problem, if any |
| POST `/shutdown` | `{}` or empty | Local only: restore every app, save preferences, return State, then stop the daemon |

`/permission` is called only after the person clicks **Allow**. The permission
request runs away from the controller lock and media worker, so waiting for a
dialog does not stop playback or local controls. Ordinary startup, inventory
refreshes and peer commands never request permission. `/shutdown` is the apps'
**Quit** action; closing a window leaves the service running. Both endpoints
require the local bearer token and cannot be forwarded through a peer.

Multiple routes for one app are allowed. Route creation is idempotent for the
same source/app/destination/output. Feedback guard excludes daemon playback,
refuses real feedback identified by the engine's capture/output topology.
Opposite directions for different apps are allowed. Private is rechecked before
media starts or recovers, including incoming playback. `private` refuses remote
routing. A lost peer marks the route `fallback` and
sets `effective_machine_id`/`effective_output_id` to home; the requested
destination remains available for recovery. Wake uses only a previously learned
MAC from an authenticated daemon; otherwise a problem explains why wake was
unavailable. The awake machine broadcasts the magic packet on its physical IPv4
interfaces (the sole exception to tailnet-only traffic). A Wi-Fi PC may not wake.
No API puts any machine to sleep.

Before a durable mutation and each save, the daemon removes the `saved` marker.
It writes the marker only after `state.json` has been successfully replaced and
flushed. A crash while idle after a successful save recovers automatically.
If the marker is missing, saved remote routes stay home until their app's sharing
is confirmed through this machine's local API (`/route`, or an explicit local
Private change). A peer cannot approve recovery, even by first removing the
route. This protects an unsaved Private change, including the debounce interval.
Missing
or malformed saved fields are defaulted or skipped; damaged privacy fields fail
closed. Invalid whole files start with sharing requiring local confirmation.
A Tailscale StableID change starts normally and clears stale routes.

`/bring-here` removes each movable app's old destinations, routes remote apps to
the selected local default output, and leaves private/unavailable apps where
they are. Read `notice`, for example `Moved 5 apps here. Discord is private and
stayed.` It does not change Private or bypass recovery approval.

## State and types

```json
{
  "revision": 1,
  "this_machine_id": "pc",
  "machines": [{"id":"pc","name":"Desk PC","platform":"windows","address":"100.64.0.1","online":true,"connected":true,"enabled":true,"is_self":true,"user_id":"123","mac_address":null,"link":"local"}],
  "apps": [{"machine_id":"pc","id":"app","name":"Music","category":"music","profile":"listen","volume":1.0,"muted":false,"private":false,"is_playing":true,"level_left":0.0,"level_right":0.0}],
  "outputs": [{"machine_id":"pc","id":"default","name":"Speakers","is_default":true,"is_virtual":false,"sample_rate":48000,"level_left":0.0,"level_right":0.0}],
  "routes": [],
  "rules": {"profile_by_app":true,"fallback_home":true,"wake":true,"feedback_guard":true,"ducking":false,"follow_me":false},
  "settings": {"enabled":true},
  "sharing_confirmation_required": false,
  "problems": []
}
```

Apps add `temporary:true` for `pid:N` identities. They have no remembered rules,
never persist across restarts, and expire when the process exits or its birth
time changes. `/unroute` works even after the app exits.
The daemon's own executable is excluded from app inventory, including another
instance of that executable with a different PID or display name.

Route fields: `id`, `source_machine_id`, `app_id`,
`destination_machine_id`, `output_id`, `profile`, `state` (`active`,
`fallback`, `paused`, `unavailable`), `effective_machine_id`,
`effective_output_id`, `follow_default_output`, nullable `retry_after_ms`, `stats`, `problems`.
Omitting `output_id` follows default-output changes automatically. A source/output
rate mismatch reports `resampling:true` and `bit_exact:false` through the engine.

Stats fields: `codec` (currently `L24`), `sample_rate`, `channels`,
`path` (`local`, `tailnet`, `fake`), `direct` (nullable boolean; null if
unmeasured), `media_port`, `delay_ms`, `ceiling_ms`, `capture_ms`,
`packetization_ms`, `network_ms`, `buffer_ms`, `playout_ms`, `device_ms`,
`output_ms` (playout plus device, kept for older readers), `jitter_ms`, `jitter_history_ms`,
`packets_sent`, `packets_lost`, `packets_late`, `dropouts`, `concealed_frames`,
`drift_ppm`, `silence_corrections`, `quiet_corrections`,
`forced_corrections`, `resampling`, `bit_exact`, `fallback_gap_ms` and
`events` (array of `{time_ms,message}`). Unknown measurements are null, never
invented zeroes. Fake-engine measurements are identified by `path:"fake"`.
Problem: `{code,message,route_id,machine_id}`; optional IDs are null.

Integration adds `stream_id`, `test_signal`, `not_bit_exact`, `quantized_samples`,
`clipped_samples`, `capture_frames`, `capture_overruns`, `capture_glitches`,
`device_frames`, `device_underruns`, `verifier_checked_frames`, `verifier_errors`,
`device_tap_frames`, `device_tap_errors`, `playout_restarts`, plus `engine`,
`transport` and `backend` diagnostic objects. Error/frame totals survive playout
restarts for that route in the current process. Device clock frames are since
the current output open. The engine object carries lateness percentiles, actual
buffer/depth/correction facts and concealments; transport carries clock/RTT and
conversion/send counters; backend reports digital silence and device counters.
`source_not_bit_exact` describes source gain/conversion separately from destination
mixing, avoiding a stale destination mixing flag being echoed back as source loss.
`backend.startup_underruns` counts output startup underruns separately; the normal
`device_underruns` total covers the supplied playback period after setup.
`/levels` app rows also carry nullable local `mixer` diagnostics (`output`,
`not_bit_exact`, `error`), including Mac backend `mixer_status`. All are volatile.
Windows local app/output meters are read-only native peak snapshots cached at
one second; routed meters update with media. Mac local-only meters still need a
backend meter seam. Surfaces request levels at 100 ms while visible.
Native capture latency is unknown: network/buffer/output delay is a lower bound,
not a measured complete capture-to-ear latency. Windows fallback gap stays null;
`backend.failure_detection_ms` is only the age of receiver confirmation when
capture was released. Do not present it as an audible silence measurement.
`required_ms` is the measured safety-buffer requirement; `buffer_ms` is held
delay. Once network Live/Watch starts, this uses the lower-envelope source
clock at the renderer minus its actual read cursor (`engine.held_ms`), not
the controller's intended `engine.target_ms`. This is an estimate, distinct
from instantaneous packet depth (`engine.buffer_depth_ms`). Before priming,
the target is used. Following the engine-3 ruling, Listen's ceiling compares required buffer
with 500 ms, permitting its deliberate 700 ms held startup until a quiet passage.
Watch compares observed delay; steady over-target readings are shown on the route, not as an ongoing outage. Live's 25 ms comparison is advisory. Repeated packet stalls can trigger extra protection on a depleted Live receiver. `engine.burst_floor_ms` is recent protection depth (bounded at 128 ms), not a limit on total delay. `stats.delay_reason` can describe the wait or subsequent catch-up.

`engine.refill_frames` counts refill silence, included in cumulative concealment. `concealed_frames` counts missing source frames requested by the renderer, including overlapping interpolation windows. With continuous resampling, `engine.affected_output_frames` counts distinct output frames affected by a missing filter sample or refill silence; not every such frame produces an audible click. A `dropouts` warning clears after five clean seconds of output (`engine.gap_recent` becomes false); Inspector keeps the lifetime totals.

Listen also reports optional `stats.delay_reason`, independent of the ceiling:
`Starting safe; it tightens in the next quiet passage.`,
`Holding extra after a gap at 10:02.`, or
`Will tighten in the next quiet passage.` The gap time is the receiver's local
wall-clock time, recorded for that incident; engine timing remains monotonic.
The field is absent when there is no held-delay explanation to show, including
at Listen's usual 500 ms floor. It does not create a Problem or banner.

Profiles: `live` (~25 ms), `watch` (~100 ms), `listen` (~500 ms).
Category table: `game`, `call`, `instrument` → live; `video`, `browser` →
watch; `music`, `podcast`, `unknown` → listen. App overrides persist.
Levels are linear 0..1; zero is silence. UI presentation (icons, colors,
theme, tabs and selected stream) belongs to the client. Per-output effects
are not controlled by v1. L24 only; no raw LAN, AirPlay, or iOS capture is
promised by this API.

When fallback_home is off, an unavailable destination pauses that route with
`state:"unavailable"` and empty effective destination IDs. Pausing sharing
through settings restores local playback. Ducking and Follow me are reserved
switches; attempts to enable them return a plain-word unavailable error.
Clients should ignore additional fields for forward compatibility.
`Machine.enabled` reports that machine's sharing setting. A paused destination
is unavailable for remote routes, so their source falls back home.
An app with no explicit routes plays at its machine's default local output.

## Integration seams

`route_control::Engine` supplies route start/receive/stop, app gain and mute,
peak meters, statistics and fallback. `sync_app` receives one controller-owned
capture/mixer plan per AppId with all its destinations; the real engine must
share capture across that plan. `default_output_changed` supervises output
changes; `media_healthy` reports media silence so fallback can precede control
loss. `would_feedback` checks the actual capture/output topology. For PID capture,
the route carries the observed process birth time; the real engine must check it
atomically when opening capture. `stop`/`fallback` must stop transmission and
release local mute even if they return an error; controller safety actions are
never rolled back. These default trait methods preserve the existing adapter seam;
`audio_types::Backend` supplies local inventory, app volume and mute. The
daemon defaults to the real platform backend and engine, with every daemon-owned
output opened as `DigitalSilence`. Only a native surface supplies the sound
opt-in, by starting the service when the app opens (V15). `--test-source` exposes one synthetic music app only while set;
its preferences/routes never persist. `--verify` requires a device callback tap
and checks the last handoff before backend zeroing. Missing tap support fails
plainly. `--verify-low-frames N` additionally verifies the Steam-only capture
helper's exact low-level signal. `--backend null` uses the real timer backend;
`--engine fake --backend null --fake-peers FILE` retains the control-only fixture.
`--fake-peers <file>` loads an array of Machine (including loopback addresses
only in explicit fake mode); `control_port` and `media_port` may be provided
on fake Machine records to run isolated instances on one PC.
Nearby and Tailscale are separate trust paths. Nearby uses one-hop local IPv4 discovery (UDP 47317), a TLS 1.3 control connection (TCP 47318) and WireGuard audio (UDP 47319). A measured route is not proof of identity. Both ends prove their daemon identity on this connection and approve the same number on first use. Pairing is saved by identity, not address. No fallback to plaintext UDP. The pair cannot administer either computer or route to a third computer. Nearby traffic reports `wireguard-nearby`.

Tailscale peers come from Tailscale status and are verified by Tailscale
whois as the same user. Control TCP 47310 binds the tailnet IP. Both sides
dial; one bidirectional link suffices. Media port negotiation is carried on
that link. Before any inventory/MAC/user data, the socket's node is authorised
and both daemons sign fresh, directional Ed25519 challenges. Protocol v2 requires
both daemons to be updated. `daemon-identity` is a user-only secret, created once;
`peer-keys.json` pins public keys by StableID on first contact. Changed keys are
refused with a visible plain-word problem. Only authenticated links participate
in arbitration; StableIDs select the preferred dial direction, not chosen nonces.
Handshake challenges time out after 3 seconds; finishing Hello has 2 seconds.

Every discovery pass re-authorises machines. Successful negative authorisation
closes links and stops media; peer heartbeats cannot restore it. A Tailscale
command failure refuses new links and retains established authorisations for
at most 60 seconds, then falls home. Tagged machines are refused both ways.
The CLI lookup tries PATH and the standard installed Windows/macOS Tailscale
locations. Discovery preserves an authenticated, negotiated media port.

Control heartbeats run about once a second and close a silent link in about
3 seconds. Accept errors are surfaced and retried. Peer inventory is capped
at 128 records per collection and 512 bytes per string; nonfinite or excessive
numeric measurements are sanitised. Only the sender's own inventory and routes
are sent to peers; foreign inventories are never rebroadcast or saved. Tokens
and identity secrets stay local.

The explicit fake-engine build uses an inventory fixture. It never opens an audio device. Fake stats and
meters do not establish any real audio quality or fallback-gap guarantee.
Local routing and approved Nearby pairing work without Tailscale. If Tailscale is unavailable, its saved destinations are not treated as trusted local hosts.

Silent acceptance commands (only these three worker-owned crates):

```powershell
cargo build -p audio-routed -p audio-route
cargo test -p route-control
cargo test -p audio-route --test end_to_end
cargo clippy -p route-control -p audio-routed -p audio-route --all-targets -- -D warnings
```

The process-level test creates isolated data directories and loopback fake
peer lists under this worktree's `target/`, starts and stops its own children,
and exercises discovery, dial-only operation, SSE, guards, local fallback,
pause/resume and recovery through the CLI. It leaves its logs for inspection.
`audio-routed --check-discovery` is a read-only check of real Tailscale JSON
and same-user whois verification; it does not start a listener or open audio.


CLI output is readable by default. Use `audio-route --json ...` for scripts.
`audio-route levels` reads the volatile view; `audio-route bring-here` uses C7.
Compatibility check on Windows (type-checks the macOS process ABI and all shared
code without installing a target or linking Apple frameworks):

```powershell
cargo check -p route-control -p audio-routed -p audio-route --features route-control/macos-compat-check
```

All three packages inherit workspace `rust-version = "1.91"`. Native macOS
linking/execution and actual waking remain integration/morning checks. Windows
and macOS process-birth queries are read-only. Test audio adapters never open
capture or output devices.

## Additions for the visual build (rulings V1-V9, 2026-11-08)

The daemon worker adds these; both surfaces build against them now, with fakes. Paths sit under `/v1` like every other path here. Older daemons omit the new fields: surfaces must treat them as absent, not as errors.

**State.**
- `settings.allow_multiple_places`: bool, default false.
- `profiles`: `[{"id":"listen","ceiling_ms":500},{"id":"watch","ceiling_ms":100},{"id":"live","ceiling_ms":25}]`. Surfaces label the delay choice with these numbers and never hard-code them.
- App `icon_id`: nullable lowercase hex string (the first 16 hex characters of the SHA-256 of the PNG).
- App `plays_home`: bool, true while the app's own native playback is audible on its machine.
- Machine `network`: nullable `{"kind":"ethernet"|"wifi"|"other","band_ghz":2.4|5|6|null}`. The owning machine reports it about itself. `band_ghz` is null wherever reading it would need a permission (it is null on macOS).

**`GET /levels`** adds `"machines":[{"id":"pc","rtt_ms":2.1}]`. `rtt_ms` is null when unmeasured. It is the control link's round trip, already exchanged by heartbeats.

**`POST /places`** sets an app's complete set of places atomically and returns State:
```json
{"machine_id":"mac","app_id":"org.mozilla.firefox","home":true,"destinations":[{"machine_id":"pc","output_id":null},{"machine_id":"air","output_id":"speakers"}],"profile":null}
```
- `home:true` means the app plays natively where it runs. Each destination is captured and played there; an omitted or null `output_id` follows that machine's default.
- A destination on the app's own machine with a specific non-home output is allowed, and is played by the daemon.
- No home and no destinations means home.
- With `allow_multiple_places` false, at most one place may be given, otherwise 400 `multiple_places_off`. `POST /route` then moves the app (it replaces its destinations) instead of adding one.
- Turning the setting off keeps each app's most recently added place and removes the others.
- `profile`, when given, applies to every destination of the app.

**`GET /history?route_id=R`** or **`?machine_id=M`**, with an optional `&since_t_ms=T`:
```json
{"interval_ms":1000,"capacity":600,"samples":[{"t_ms":120000,"delay_ms":61.2,"network_ms":4.0,"buffer_ms":40.1,"playout_ms":12.0,"device_ms":5.1,"output_ms":17.1,"jitter_ms":1.2,"lost":0,"late":0,"dropouts":0}]}
```
- Machine samples are `{"t_ms":120000,"rtt_ms":2.1}`.
- `t_ms` is milliseconds on this daemon's monotonic clock. Counts are per-interval deltas, and unknown numbers are null.
- History exists only for routes where this machine is the source or the destination, and for machines with a control link; anything else returns 404.
- The ring is allocated when the route or link starts and freed when it stops. It is never saved.

**`GET /icons/{icon_id}`** returns `image/png` (128 px, at most 48 KB) with `Cache-Control: max-age=31536000, immutable`.
- An icon of a peer's app is fetched once over the control link, waiting at most 2 s; if that fails, the reply is 404 and the surface tries again on its next state change.
- Peer icons are held in memory only, capped at 4 MB.
- Icon extraction never triggers a permission prompt.

**Problems.**
- Messages name apps by display name and never contain parser or OS error text verbatim.
- Problems about an app that is neither playing nor routed are not raised (rulings U10, U11).

## Additions from latency-8 (2026-11-09)
- `delay_ms` is end to end: sender capture (`capture_ms`, native capture IO including any timestamp hold) plus worst-case packet wait (`packetization_ms`), network (RTT/2), safety buffer, playout queue (`playout_ms`) and the device's own latency (`device_ms`). It is an OS-reported estimate, not an acoustic measurement. The new fields are nullable and additive; older peers omit them and readers degrade quietly. The 1 Hz history rings carry them too.
- Same-machine routes use `path: "local"`: shared capture feeds the local render directly, with no packets, network or network safety buffer (L3).
- `GET /v1/instrument` (authenticated) describes the daemon for the lead's isolated latency proof (`ops/lead/latency.py`), which refuses audible, fake or production-port daemons.

