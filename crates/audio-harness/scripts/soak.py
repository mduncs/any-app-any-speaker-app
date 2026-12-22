"""Silent release simulation matrix. Run after cargo build --release -p audio-harness.
Two CPU workers; no sockets or devices. All FAIL verdicts stay in summary.json.
"""
import argparse
import concurrent.futures
import json
import hashlib
import os
from pathlib import Path
import subprocess
import time

parser = argparse.ArgumentParser()
parser.add_argument("--seconds", type=float, default=3600)
parser.add_argument("--jobs", type=int, default=2)
parser.add_argument("--resume", action="store_true")
parser.add_argument("--profiles", nargs="+", choices=["listen", "watch", "live"], default=["listen", "watch", "live"])
parser.add_argument("--presets", nargs="+", choices=["quiet", "wifi-busy"], default=["quiet", "wifi-busy"])
args = parser.parse_args()
root = Path(os.environ["CARGO_TARGET_DIR"])
exe = root / "release" / ("audio-harness.exe" if os.name == "nt" else "audio-harness")
out = root / "matrix"
out.mkdir(exist_ok=True)
metadata = dict(binary_sha256=hashlib.sha256(exe.read_bytes()).hexdigest(), seconds=args.seconds)
previous = json.loads((out / "metadata.json").read_text()) if (out / "metadata.json").exists() else None
resume = args.resume and previous == metadata
(out / "metadata.json").write_text(json.dumps(metadata, indent=2))
cases = [(p, n, ppm) for p in args.profiles
         for n in args.presets for ppm in [-5, 5, -20, 20, -50, 50, -200, 200]]

def run(case):
    profile, preset, ppm = case
    name = f"{profile}-{preset}-{ppm}"
    dest = out / (name + ".json")
    start = time.monotonic()
    command = [str(exe), "sim", "--profile", profile, "--preset", preset,
               "--seconds", str(args.seconds), "--ppm", str(ppm), "--out", str(dest)]
    # Deliberately above the ceiling: known busy networks get a safe startup.
    # This remains a FAIL overall; quality checks can still pass independently.
    if preset == "wifi-busy" and profile == "listen":
        command += ["--startup-ms", "700"]
    if resume and dest.exists():
        completed = None
    else:
        completed = subprocess.run(command, capture_output=True, text=True, check=False)
    if completed is not None:
        (out / (name + ".log")).write_text(completed.stdout + completed.stderr)
        if completed.returncode not in (0, 1):
            raise RuntimeError(f"{name}: {completed.stderr}")
    report = json.loads(dest.read_text())
    stats, verification = report["stats"], report["verification"]
    row = dict(profile=profile, preset=preset, ppm=ppm, passed=report["passed"],
               concealed=stats["concealed_packets"], corrections=len(verification["corrections"]),
               inserted=stats["inserted_frames"], removed=stats["removed_frames"],
               errors=verification["errors"], quality=verification["splice_highpass_residual_ratio"],
               clock=stats["estimated_clock_difference_ppm"], confidence=stats["clock_confidence_ppm"],
               target=stats["target_ms"], required=stats["required_ms"], p999=stats["lateness_p999_ms"],
               reasons=report["reasons"], wall_seconds=round(time.monotonic()-start, 1))
    print(json.dumps(row), flush=True)
    return row

with concurrent.futures.ThreadPoolExecutor(max_workers=max(1, min(args.jobs, 2))) as pool:
    rows = list(pool.map(run, cases))
(out / "summary.json").write_text(json.dumps(rows, indent=2))
