"""Compare two authenticated /levels snapshots; never opens an audio device."""
import argparse
import json
from pathlib import Path

p = argparse.ArgumentParser()
p.add_argument("before")
p.add_argument("after")
p.add_argument("--seconds", type=float, default=0)
p.add_argument("--frames", type=int, default=0)
p.add_argument("--mixed", action="store_true")
p.add_argument("--routes", type=int, required=True, help="expected verified route count")
a = p.parse_args()
before = {r["id"]: r["stats"] for r in json.loads(Path(a.before).read_text())["routes"]}
after = json.loads(Path(a.after).read_text())["routes"]
checks = []
count_errors = []
if a.routes < 1 or len(before) != a.routes or len(after) != a.routes:
    count_errors.append("expected {} routes, got {} before and {} after".format(a.routes, len(before), len(after)))
if set(before) != {r["id"] for r in after}:
    count_errors.append("route identities changed during the proof")
for route in after:
    stats = route["stats"]
    old = before.get(route["id"], {})
    errors = []
    if route.get("state") != "active":
        errors.append("route is not active")
    if not stats.get("device_frames"):
        errors.append("device clock is missing")
    for field in ["verifier_errors", "device_tap_errors", "device_underruns", "dropouts", "playout_restarts", "concealed_frames", "capture_glitches", "capture_overruns"]:
        if (stats.get(field) or 0) != 0 or (stats.get(field) or 0) != (old.get(field) or 0):
            errors.append("{} changed: {} -> {}".format(field, old.get(field, 0), stats.get(field, 0)))
    for field in ["send_errors", "token_drops", "sender_send_errors", "sender_token_drops"]:
        value = stats.get("transport", {}).get(field, 0)
        if value:
            errors.append("{}={}".format(field, value))
    verified = stats.get("verifier_checked_frames", 0) - old.get("verifier_checked_frames", 0)
    expected = a.frames or a.seconds * stats["sample_rate"] * 0.98
    if verified < expected:
        errors.append("incomplete frame verification: {} < {}".format(verified, expected))
    output_rate=stats.get("backend",{}).get("sample_rate",stats["sample_rate"])
    if stats.get("device_frames", 0) - old.get("device_frames", 0) < a.seconds * output_rate * 0.98:
        errors.append("device clock stalled or restarted")
    if not stats.get("backend", {}).get("digital_silence"):
        errors.append("digital silence was not confirmed")
    if a.mixed and not stats.get("not_bit_exact"):
        errors.append("mixing was incorrectly labelled bit-exact")
    ceiling_value = stats.get("required_ms") if stats["ceiling_ms"] == 500 else stats.get("delay_ms")
    ceiling = ceiling_value is not None and ceiling_value <= stats["ceiling_ms"]
    checks.append({"route": route["id"], "verified_frames": verified, "continuity_pass": not errors,
                   "ceiling_pass": ceiling, "required_ms": stats.get("required_ms"), "held_ms": stats.get("buffer_ms"),
                   "delay_ms": stats.get("delay_ms"), "errors": errors})
print(json.dumps({"passed": not count_errors and len(checks) == a.routes and all(c["continuity_pass"] and c["ceiling_pass"] for c in checks),
                  "routes": checks, "count_errors": count_errors}, indent=2))
raise SystemExit(0 if not count_errors and len(checks) == a.routes and all(c["continuity_pass"] and c["ceiling_pass"] for c in checks) else 1)
