# Send a microphone or audio input

On the computer **with the microphone**, open **Inputs** in the menu bar or
tray. Choose a local input, then a specific output on another connected,
unlocked computer. Click **Send**. Choose headphones if the two devices are
near each other: there is no acoustic echo cancellation. **Stop** is visible
on both computers even with the chooser folded.

Both computers need a version with Inputs and sharing turned on. **Live**
is the default for speech. Watch and Listen use the same buffering and
transport profiles as app audio. Mono plays on both stereo channels; the
receiver adapts to its output rate. No local microphone monitoring, system
default changes or app volume/mute changes are involved.

## Privacy and device behavior

- Starting the app, opening Inputs and selecting devices do not open a
  microphone. Only a local Send action starts it. Other computers cannot ask
  the source to open an input. Idle input lists stay local; only the selected
  receiver sees the active input's name. Native device paths stay local.
- On a Mac, the first **Send** can request Microphone access. If denied, open
  **System Settings → Privacy & Security → Microphone** and enable the app.
  The daemon and CLI only check access; they do not request it. On Windows,
  enable microphone access for desktop apps in **Settings → Privacy & security
  → Microphone**. App loopback capture is a separate permission and path.
- Each input has one destination. Same-computer playback and opposing input
  routes between the same two computers are blocked. The output is pinned,
  even when it was the default when picked. It never falls back to another
  speaker. Disconnecting a selected device, losing the peer, failing media
  health checks, pausing sharing or sleeping ends the session. Choose Send
  again after recovery. Input sessions are never saved or restored.
- Core Audio HAL and shared-mode WASAPI use the selected endpoint's native
  floating-point mix format (1–8 channels, 8–192 kHz). Mac virtual/aggregate
  sources and known playback mixes are excluded to reduce feedback risk.
  Windows accepts a virtual capture endpoint if the driver identifies it as
  a [microphone or headset](https://learn.microsoft.com/en-us/windows/win32/coreaudio/pkey-audioendpoint-formfactor),
  not a loopback or stereo mix. A streaming mic is only useful if another
  program is feeding it. This does not install a virtual microphone. Input streams
  use the existing media worker, packetization, resampling and playout clock.

## CLI and local API

Run on the source. Use IDs from the two lists, not the display names.
The first colon separates the destination machine from its full output ID.

```sh
audio-route inputs
audio-route outputs
audio-route send-input INPUT_ID MACHINE_ID:OUTPUT_ID --profile live
audio-route --json levels
audio-route stop-input INPUT_ID
```

The authenticated local API has `GET /v1/inputs` for local devices and
`POST /v1/input` with one of these JSON bodies:

```json
{"action":"send","machine_id":"SOURCE","input_id":"INPUT_ID","destination_machine_id":"RECEIVER","output_id":"OUTPUT_ID","profile":"live"}
```

```json
{"action":"stop","machine_id":"SOURCE","input_id":"INPUT_ID"}
```

In state, `input_receivers` identifies compatible machines. Active sessions
use the existing route statistics, with an opaque `input:` ID in `app_id`.
Inputs are not apps; don't use app routing, mixer or preference endpoints.
`GET /v1/levels` includes only active outgoing inputs in `inputs`.

## Dictation or another reader, without a speaker

An app on the **receiving** computer can explicitly offer a one-use audio
reader. For a CLI consumer, pipe `audio-route receive-input SOURCE_MACHINE_ID`
to a program that accepts signed 16-bit little-endian, 16 kHz mono PCM on
stdin (no WAV header). This does not install a virtual microphone or make
the feed appear as an OS input.

On the **source** computer choose **Audio reader (no speaker)** under Inputs,
then **Send**. Or use `audio-route input-feeds` and
`audio-route send-input INPUT_ID RECEIVER_ID:FEED_ID`. The receiving process
cannot select or activate a microphone. One reader accepts one input at a
time; it is never offered as an app output. Stop, reader disconnect, a
stalled reader or loss of the connection ends the session. A new session
requires a fresh reader and another Send.

For direct integration, the authenticated local
`POST /v1/input-feed` request body is `{"source_machine_id":"SOURCE"}`.
The response body is the live binary PCM stream. Headers `X-Input-Output-Id`,
`X-Audio-Format`, `X-Audio-Rate` and `X-Audio-Channels` identify the invitation
and format. Only the selected source sees the invitation over the peer link.
No sound device opens on the receiving side. An unused invitation expires
after two minutes. The existing receiver clock and sample-rate converter
feed a bounded, nonblocking queue in 10 ms blocks; no audio files are written.

## Silent regression

With the daemon and CLI built, run
`python3 crates/audio-routed/scripts/input-check.py target/debug`.
This runs two isolated loopback daemons using the real media path and null
audio devices, checks mono capture, packet transfer, playout and both stops.
Add `--receiver-stop` to stop from the destination, or `--feed` to check the
PCM pipe and automatic stop when the reader disconnects.
It does not test microphone grants, drivers or acoustic latency.
