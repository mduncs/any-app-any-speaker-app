"""Isolated input → UDP → output regression. Both devices are silent timers.

Run after building audio-route and audio-routed; pass their directory as argv[1].
Use --feed for the one-shot reader or --receiver-stop to stop on the output side.
No discovery, native audio, app launch, live data directory or permission prompt.
"""
import json
import pathlib
import socket
import subprocess
import sys
import tempfile
import time


def check(binaries, feed, receiver_stop):
    root = pathlib.Path(__file__).resolve().parents[3] / ".scratch.noindex"
    root.mkdir(exist_ok=True)
    root = pathlib.Path(tempfile.mkdtemp(prefix="input-loopback-", dir=root))
    endpoints = {}
    sockets = []
    for name in ("a", "b"):
        ports = {}
        for purpose in ("api", "control", "media"):
            sock = socket.socket(type=socket.SOCK_DGRAM if purpose == "media" else socket.SOCK_STREAM)
            sock.bind(("127.0.0.1", 0))
            ports[purpose] = sock.getsockname()[1]
            sockets.append(sock)
        endpoints[name] = ports
    for sock in sockets:
        sock.close()

    def flags(name):
        return ["--data-dir", root / name, "--api-port", str(endpoints[name]["api"])]

    def cli(name, *args):
        reply = subprocess.run([binaries / "audio-route", "--json", *flags(name), *args],
                               capture_output=True, timeout=6, check=True)
        return json.loads(reply.stdout)

    def until(condition):
        deadline = time.monotonic() + 12
        while time.monotonic() < deadline:
            try:
                if condition():
                    return
            except subprocess.CalledProcessError:
                pass  # daemon not yet listening
            time.sleep(0.1)
        raise TimeoutError("Loopback state did not converge.")

    children = []
    try:
        for name, peer in (("a", "b"), ("b", "a")):
            fixture = root / f"{name}-peers.json"
            fixture.write_text(json.dumps([dict(
                id=peer, name=peer, platform="test", address="127.0.0.1",
                online=True, enabled=True, connected=False, is_self=False, link="fake",
                user_id="fake-user", control_port=endpoints[peer]["control"],
                media_port=endpoints[peer]["media"],
            )]))
            children.append(subprocess.Popen([
                binaries / "audio-routed", "--backend", "null", "--fake-peers", fixture,
                "--id", name, *flags(name), "--control-port", str(endpoints[name]["control"]),
                "--media-port", str(endpoints[name]["media"]),
            ], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL))
        until(lambda: "b" in cli("a", "status")["input_receivers"])
        device, = cli("a", "inputs")
        assert device["channels"] == 1 and not cli("a", "levels")["inputs"]
        assert all(i["machine_id"] == "b" for i in cli("b", "status")["inputs"])
        if feed:
            reader = subprocess.Popen([binaries / "audio-route", *flags("b"), "receive-input", "a"],
                                      stdout=subprocess.PIPE, stderr=subprocess.PIPE)
            children.append(reader)
            until(lambda: cli("a", "input-feeds"))
            offered, = cli("a", "input-feeds")
            assert offered["machine_id"] == "b" and offered["source_machine_id"] == "a"
            assert not cli("a", "levels")["inputs"], "a reader cannot start the microphone"
            assert all(o["id"] != offered["id"] for o in cli("a", "outputs"))
            cli("a", "send-input", device["id"], "b:" + offered["id"])
            until(lambda: any(r["stats"]["device_frames"] > 3200 for r in cli("b", "levels")["routes"]))
            assert reader.poll() is None
            reader.terminate()
            pcm, _ = reader.communicate(timeout=3)
            assert len(pcm) >= 3200 and len(pcm) % 2 == 0 and not any(pcm)
            until(lambda: not cli("a", "levels")["routes"] and not cli("a", "input-feeds"))
            assert not cli("a", "levels")["inputs"] and not cli("b", "levels")["routes"]
            print(f"PASS: {len(pcm) // 2} mono s16le frames, no speaker, disconnect stopped sender.")
            return
        cli("a", "send-input", device["id"], "b:null:timer", "--profile", "live")
        until(lambda: any(r["stats"]["device_frames"] > 0 for r in cli("b", "levels")["routes"]))
        # Outlast the input-specific receiver acknowledgement watchdog.
        time.sleep(3.1)
        source, sink = cli("a", "levels"), cli("b", "levels")
        assert len(source["inputs"]) == 1 and not sink["inputs"]
        tx, rx = source["routes"][0]["stats"], sink["routes"][0]["stats"]
        assert tx["capture_frames"] > 0 and tx["packets_sent"] > 0 and tx["channels"] == 1
        assert tx["stream_id"] == rx["stream_id"] and rx["device_frames"] > 0
        if receiver_stop:
            cli("b", "--machine", "a", "unroute", device["id"], "b:null:timer")
        else:
            cli("a", "stop-input", device["id"])
        until(lambda: not cli("b", "levels")["routes"])
        assert not cli("a", "levels")["inputs"] and not cli("a", "status")["routes"]
        print(f"PASS: {tx['capture_frames']} captured mono frames, {tx['packets_sent']} packets, "
              f"{rx['device_frames']} played frames; both sides stopped.")
    finally:
        for process in children:
            if process.poll() is None:
                process.terminate()
        for process in children:
            process.wait(timeout=6)


if __name__ == "__main__":
    check(pathlib.Path(sys.argv[1]).resolve(), "--feed" in sys.argv[2:], "--receiver-stop" in sys.argv[2:])
