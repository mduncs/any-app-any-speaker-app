"""Loopback only. Null RenderStream is always DigitalSilence; no physical device.
Terminates only the sender process it creates for the peer-loss case.
"""
import json
import os
from pathlib import Path
import subprocess
import time

root = Path(os.environ["CARGO_TARGET_DIR"])
exe = str(root / "release" / ("audio-harness.exe" if os.name == "nt" else "audio-harness"))
out = root / "udp-checks"
out.mkdir(exist_ok=True)

def case(name, rxseconds, txseconds, pace="timer", kill=False):
    dest = out / (name + "-receive.json")
    rx = [exe, "receive", "--loopback", "--bind", "127.0.0.1:48411", "--peer",
          "127.0.0.1:48412", "--profile", "listen", "--seconds", str(rxseconds),
          "--pace", pace, "--out", str(dest)]
    if pace == "null":
        rx += ["--startup-ms", "350"]
    tx = [exe, "send", "--loopback", "--bind", "127.0.0.1:48412", "--peer",
          "127.0.0.1:48411", "--profile", "listen", "--seconds", str(txseconds),
          "--out", str(out / (name + "-send.json"))]
    started = time.monotonic()
    receiver = subprocess.Popen(rx, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    sender = None
    try:
        time.sleep(0.3)
        sender = subprocess.Popen(tx, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        if kill:
            time.sleep(2.0)
            sender.terminate()
        senderlog = sender.communicate(timeout=txseconds+15)[0]
        receiverlog = receiver.communicate(timeout=rxseconds+20)[0]
    finally:
        for process in [sender, receiver]:
            if process is not None and process.poll() is None:
                process.terminate()
                process.communicate(timeout=5)
    (out / (name + ".log")).write_text(senderlog + "\n" + receiverlog)
    report = json.loads(dest.read_text())
    elapsed = time.monotonic()-started
    print(name, round(elapsed, 2), report["passed"], report["reasons"], flush=True)
    if name == "null-silent":
        assert report["passed"], report["reasons"]
    elif name == "short-sender":
        assert not report["passed"] and any("End frame total" in s for s in report["reasons"])
    else:
        assert not report["passed"] and elapsed < 10, report["reasons"]
        assert any("timed out" in s for s in report["reasons"])

case("null-silent", 5, 5, "null")
case("short-sender", 3, 1)
case("peer-loss", 60, 60, kill=True)
