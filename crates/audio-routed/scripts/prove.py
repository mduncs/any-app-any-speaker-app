"""Silent real-daemon acceptance on one PC's actual Tailscale address.

The second PC daemon substitutes for the unavailable Mac. This does not test
Wi-Fi or cross-machine clocks. No firewall or system audio setting is changed.
"""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import time
import urllib.error
import urllib.request


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--seconds", type=int, default=20)
    parser.add_argument("--profile", choices=["listen", "watch", "live"], default="listen")
    parser.add_argument("--virtual-output", action="store_true", help="Require Steam Streaming Speakers instead of the default output")
    parser.add_argument("--reverse", action="store_true")
    parser.add_argument("--both", action="store_true")
    parser.add_argument("--fault", action="store_true")
    parser.add_argument("--cli", action="store_true")
    parser.add_argument("--base-port", type=int, default=48412)
    parser.add_argument("--capture-frames", type=int, default=0)
    parser.add_argument("--mix", action="store_true")
    parser.add_argument("--stress-threads", type=int, default=0)
    args = parser.parse_args()
    if not 0 <= args.stress_threads <= 32:
        parser.error("--stress-threads must be 0..32")
    # Keep the real signal alive throughout startup and the entire measured run.
    if args.capture_frames:
        args.capture_frames = max(args.capture_frames, (args.seconds + 20) * 48000)
    if args.stress_threads:
        # Worker shells may inherit BelowNormal. Keep the test daemons and
        # polling probe at the same normal process priority as the busy load.
        import ctypes
        from ctypes import wintypes
        kernel32 = ctypes.windll.kernel32
        kernel32.GetCurrentProcess.restype = wintypes.HANDLE
        kernel32.SetPriorityClass.argtypes = [wintypes.HANDLE, wintypes.DWORD]
        if not kernel32.SetPriorityClass(kernel32.GetCurrentProcess(), subprocess.NORMAL_PRIORITY_CLASS):
            raise RuntimeError("Could not set the test probe to normal priority")
    if args.mix and not args.capture_frames:
        parser.error("--mix needs --capture-frames so the two apps are distinct")
    if shutil.disk_usage("D:/any-app-any-speaker-work").free < 10 * 1024**3:
        raise RuntimeError("D: has less than 10 GiB free; stopping")
    target = Path(os.environ["CARGO_TARGET_DIR"])
    root = target / "proof" / (time.strftime("%Y%m%d-%H%M%S") + "-" + args.profile + "-" + str(os.getpid()))
    root.mkdir(parents=True)
    binary = target / "release" / "audio-routed.exe"
    cli = target / "release" / "audio-route.exe"
    address = subprocess.check_output(["tailscale", "ip", "-4"], universal_newlines=True).strip()
    children = []
    handles = []
    ports = [args.base_port, args.base_port+100]
    source_app = "test:music"
    test_apps = {source_app}
    child_env = dict(os.environ)
    child_env["APPDATA"] = str(root / "isolated-appdata")

    def start(index):
        directory = root / str(index)
        directory.mkdir(exist_ok=True)
        log = (directory / "daemon.log").open("a")
        handles.append(log)
        command = [str(binary), "--id", "pc-" + str(index), "--data-dir", str(directory),
                   "--api-port", str(ports[index]), "--control-port", str(ports[index] - 2),
                   "--media-port", str(ports[index] - 1), "--local-peer",
                   "pc-{}:{}:{}".format(1-index, ports[1-index]-2, ports[1-index]-1),
                   "--test-source", "--verify"]
        if args.capture_frames:
            command += ["--verify-low-frames", str(args.capture_frames)]
        child = subprocess.Popen(command, env=child_env, stdin=subprocess.DEVNULL, stdout=log, stderr=log,
                                 creationflags=subprocess.CREATE_NO_WINDOW | subprocess.NORMAL_PRIORITY_CLASS)
        children.append(child)
        return child

    def request(index, path="state", body=None):
        token = (root / str(index) / "api-token").read_text().strip()
        req = urllib.request.Request("http://127.0.0.1:{}/v1/{}".format(ports[index], path),
                                     data=None if body is None else json.dumps(body).encode(),
                                     headers={"Authorization": "Bearer " + token, "Content-Type": "application/json"})
        with urllib.request.urlopen(req, timeout=5) as response:
            return json.load(response)

    def wait(predicate, seconds=30):
        deadline = time.monotonic() + seconds
        last = None
        while time.monotonic() < deadline:
            try:
                last = [request(0), request(1)]
                if predicate(last):
                    return last
            except (OSError, ValueError, urllib.error.URLError):
                pass
            time.sleep(0.1)
        if last:
            (root / "timeout-state.json").write_text(json.dumps(last, indent=2))
        raise RuntimeError("Timed out waiting for daemon state; see timeout-state.json")

    def route(index, app=None):
        body = {"machine_id": "pc-" + str(index), "app_id": app or source_app,
                "destination_machine_id": "pc-" + str(1-index), "profile": args.profile}
        if args.virtual_output:
            outputs = [o for o in request(1-index)["outputs"] if o["machine_id"] == "pc-" + str(1-index)
                       and o["is_virtual"] and "steam streaming speakers" in o["name"].lower()]
            if len(outputs) != 1:
                raise RuntimeError("Need exactly one Steam Streaming Speakers virtual output")
            body["output_id"] = outputs[0]["id"]
        return request(index, "route", body)

    result = {"substitution": "two Windows daemons, same PC tailnet IP; no Mac or Wi-Fi traversal",
              "address": address, "profile": args.profile, "requested_seconds": args.seconds,
              "samples": [], "binary_sha256": None}
    import hashlib
    result["binary_sha256"] = hashlib.sha256(binary.read_bytes()).hexdigest()
    first = start(0)
    second = start(1)
    try:
        states = wait(lambda s: all(any(m["connected"] and not m["is_self"] for m in v["machines"])
                                   and any(o["machine_id"] != v["this_machine_id"] for o in v["outputs"]) for v in s))
        result["inventory"] = [{"apps": s["apps"], "outputs": s["outputs"]} for s in states]
        source = 1 if args.reverse else 0
        if args.capture_frames:
            helper_path = target / "release" / "capture-helper.exe"
            helper_log = (root / "helper.log").open("w")
            handles.append(helper_log)
            helper = subprocess.Popen([str(helper_path), str(args.capture_frames)], stdin=subprocess.PIPE,
                                      stdout=subprocess.PIPE, stderr=helper_log, universal_newlines=True,
                                      creationflags=subprocess.CREATE_NO_WINDOW)
            children.append(helper)
            if not helper.stdout.readline().startswith("READY "):
                raise RuntimeError("The Steam-only helper did not open; see helper.log")
            source_app = str(helper_path.resolve()).lower()
            test_apps.add(source_app)
            states = wait(lambda s: any(a["id"] == source_app and a["machine_id"] == "pc-" + str(source) for a in s[source]["apps"]))
            result["capture"] = {"app_id": source_app, "frames": args.capture_frames, "peak_limit_dbfs": -90}
        route(source)
        if args.both:
            route(1-source, "test:music")
        if args.mix:
            route(source, "test:music")
        if args.capture_frames:
            time.sleep(1)
            helper.stdin.write("PLAY\n")
            helper.stdin.flush()
        # Include pipeline startup in raw observations; duration starts only
        # when a real device callback has seen non-priming verified samples.
        deadline = time.monotonic() + 15
        while time.monotonic() < deadline:
            levels = [request(0, "levels"), request(1, "levels")]
            ready = True
            for index in ([0, 1] if args.both else [1-source]):
                owned = [r for r in levels[index]["routes"] if next((t["destination_machine_id"] for t in request(index)["routes"] if t["id"] == r["id"]), None) == "pc-" + str(index)]
                ready = ready and len(owned) == (2 if args.mix else 1) and all(r["stats"]["verifier_checked_frames"] > 1000 for r in owned)
            if ready:
                break
            time.sleep(0.25)
        else:
            result["startup_failed"] = True
        baseline = [request(0, "levels"), request(1, "levels")]
        if args.stress_threads:
            load_log = (root / "cpu-load.log").open("w")
            handles.append(load_log)
            load = subprocess.Popen([str(target / "release" / "cpu-load.exe"), str(args.stress_threads), str(args.seconds + 1)],
                                    stdout=load_log, stderr=load_log, creationflags=subprocess.CREATE_NO_WINDOW | subprocess.NORMAL_PRIORITY_CLASS)
            children.append(load)
            import ctypes
            from ctypes import wintypes
            get_priority = ctypes.windll.kernel32.GetPriorityClass
            get_priority.argtypes = [wintypes.HANDLE]
            get_priority.restype = wintypes.DWORD
            priority = get_priority(int(load._handle))
            result["stress"] = {"threads": args.stress_threads, "priority": "normal", "priority_class": priority, "pid": load.pid}
            if priority != subprocess.NORMAL_PRIORITY_CLASS:
                raise RuntimeError("CPU load did not start at normal priority")
        started = time.monotonic()
        next_sample = started
        while time.monotonic()-started < args.seconds:
            if time.monotonic() >= next_sample:
                result["samples"].append({"elapsed": time.monotonic()-started,
                                          "levels": [request(0, "levels"), request(1, "levels")]})
                next_sample += 5
            time.sleep(0.1)
        result["elapsed_seconds"] = time.monotonic()-started
        if args.stress_threads:
            created, exited, kernel, user = (wintypes.FILETIME() for _ in range(4))
            get_times = ctypes.windll.kernel32.GetProcessTimes
            get_times.argtypes = [wintypes.HANDLE] + [ctypes.POINTER(wintypes.FILETIME)] * 4
            if get_times(int(load._handle), ctypes.byref(created), ctypes.byref(exited), ctypes.byref(kernel), ctypes.byref(user)):
                result["stress"]["cpu_seconds"] = (((kernel.dwHighDateTime + user.dwHighDateTime) << 32) + kernel.dwLowDateTime + user.dwLowDateTime) / 10000000.
            if load.poll() not in (None, 0):
                raise RuntimeError("CPU load exited early")
        result["final"] = [request(0), request(1)]
        result["levels"] = [request(0, "levels"), request(1, "levels")]
        reasons = []
        receiver_indices = [0, 1] if args.both else [1-source]
        for index in receiver_indices:
            expected_count = 2 if args.mix else 1
            expected_routes = [r for r in result["final"][index]["routes"] if r["destination_machine_id"] == "pc-" + str(index)]
            if len(expected_routes) != expected_count:
                reasons.append("{}: expected {} receiver routes, got {}".format(index, expected_count, len(expected_routes)))
            observed = 0
            for runtime in result["levels"][index]["routes"]:
                route_state = next((r for r in result["final"][index]["routes"] if r["id"] == runtime["id"]), None)
                if not route_state or route_state["destination_machine_id"] != "pc-" + str(index):
                    continue
                observed += 1
                stats = runtime["stats"]
                if route_state["state"] != "active":
                    reasons.append("{}: route {} is {}".format(index, runtime["id"], route_state["state"]))
                if args.mix and not stats.get("not_bit_exact"):
                    reasons.append("mixing was incorrectly labelled bit-exact")
                for field in ["verifier_errors", "device_tap_errors", "device_underruns", "playout_restarts", "dropouts", "concealed_frames", "capture_glitches", "capture_overruns"]:
                    if stats.get(field):
                        reasons.append("{}: {}={}".format(index, field, stats[field]))
                old = next((r["stats"] for r in baseline[index]["routes"] if r["id"] == runtime["id"]), {})
                observed_stats = [old, stats] + [r["stats"] for sample in result["samples"]
                    for r in sample["levels"][index]["routes"] if r["id"] == runtime["id"]]
                streams = {s.get("stream_id") for s in observed_stats if s.get("stream_id") is not None}
                if len(streams) != 1:
                    reasons.append("{}: observed {} streams".format(index, len(streams)))
                if not stats.get("transport", {}).get("clock_samples") or stats.get("network_ms") is None:
                    reasons.append("{}: no measured network delay".format(index))
                verified = stats["verifier_checked_frames"] - old.get("verifier_checked_frames", 0)
                minimum = args.seconds * stats["sample_rate"] * 0.98
                if verified < minimum:
                    reasons.append("{}: incomplete whole-run verification {} < {}".format(index, verified, minimum))
                ceiling_value = stats.get("required_ms") if args.profile == "listen" else stats["delay_ms"]
                if ceiling_value is None or (args.profile != "live" and ceiling_value > {"listen": 500, "watch": 100}[args.profile]):
                    reasons.append("{}: ceiling exceeded or unmeasured: required {} ms, delay {} ms".format(index, stats.get("required_ms"), stats["delay_ms"]))
            if observed != expected_count:
                reasons.append("{}: only {} verified receiver routes, expected {}".format(index, observed, expected_count))
        for index, levels in enumerate(result["levels"]):
            for runtime in levels["routes"]:
                stats = runtime["stats"]
                for field in ["capture_glitches", "capture_overruns"]:
                    if stats.get(field): reasons.append("{}: {}={}".format(index, field, stats[field]))
                for field in ["send_errors", "token_drops", "sender_send_errors", "sender_token_drops"]:
                    if stats.get("transport", {}).get(field): reasons.append("{}: {}={}".format(index, field, stats["transport"][field]))
        result["baseline"] = baseline
        result["reasons"] = reasons
        result["passed"] = not reasons and not result.get("startup_failed")
        if args.mix:
            # Stop only the synthetic test route while real helper capture and
            # the shared device continue. This observes teardown isolation.
            index = 1-source
            remaining_id = next(r["id"] for r in result["final"][index]["routes"] if r["app_id"] == source_app and r["destination_machine_id"] == "pc-" + str(index))
            old = next(r["stats"] for r in request(index, "levels")["routes"] if r["id"] == remaining_id)
            request(source, "unroute", {"machine_id": "pc-" + str(source), "app_id": "test:music"})
            time.sleep(2)
            remaining = next(r for r in request(index, "levels")["routes"] if r["id"] == remaining_id)
            result["stop_one"] = {"before": old, "after": remaining}
            for field in ["device_underruns", "playout_restarts", "concealed_frames", "verifier_errors", "device_tap_errors"]:
                if (remaining["stats"].get(field) or 0) != (old.get(field) or 0):
                    result["reasons"].append("stopping another route changed " + field)
            if remaining["state"] != "active" or remaining["stats"]["verifier_checked_frames"] - old["verifier_checked_frames"] < 1.8 * 48000:
                result["reasons"].append("remaining route did not keep playing after teardown")
            result["passed"] = result["passed"] and not result["reasons"]
        if args.cli:
            # Every command explicitly names the isolated test app; bulk commands
            # are excluded because these inventories also contain real apps.
            commands = [["apps"], ["outputs"], ["volume", "test:music", "0.5"],
                        ["mute", "test:music", "on"], ["mute", "test:music", "off"],
                        ["volume", "test:music", "1"], ["private", "test:music", "on"],
                        ["route", "test:music", "pc-" + str(1-source)],
                        ["private", "test:music", "off"], ["route", "test:music", "pc-" + str(1-source)],
                        ["unroute", "test:music"], ["forget-peer", "pc-" + str(1-source)]]
            result["cli"] = []
            for command_index, command in enumerate(commands):
                process = subprocess.run([str(cli), "--data-dir", str(root / str(source)), "--api-port",
                                          str(ports[source])] + command, stdout=subprocess.PIPE,
                                         stderr=subprocess.PIPE, universal_newlines=True,
                                         creationflags=subprocess.CREATE_NO_WINDOW)
                result["cli"].append({"command": command, "exit": process.returncode,
                                      "stdout": process.stdout, "stderr": process.stderr})
                expected = 1 if command_index == 7 else 0
                if process.returncode != expected or (expected and "private" not in (process.stdout + process.stderr).lower()):
                    result["reasons"].append("CLI {}: unexpected exit/message".format(command))
                    result["passed"] = False
            route(source)
            wait(lambda s: any(r["state"] == "active" and r["source_machine_id"] == "pc-" + str(source)
                              and r["stats"]["verifier_checked_frames"] > 0 for r in s[source]["routes"]))
        if args.fault:
            # Test an idle crash after a completed save, rather than deliberately
            # interrupting the privacy/settings debounce transaction.
            time.sleep(1)
            victim = first if source else second
            killed = time.monotonic()
            victim.kill()
            victim.wait(timeout=10)
            fallback = None
            while time.monotonic()-killed < 8:
                state = request(source)
                matching = [r for r in state["routes"] if r["source_machine_id"] == "pc-" + str(source)]
                if matching and all(r["state"] == "fallback" for r in matching):
                    fallback = {"observed_after_ms": (time.monotonic()-killed)*1000, "routes": matching}
                    break
                time.sleep(0.01)
            result["fault"] = {"fallback": fallback, "audible_gap_ms": None,
                               "limitation": "No audible gap witness; Windows existing streams may require reopen."}
            if fallback is None:
                result["reasons"].append("receiver loss did not produce visible fallback within eight seconds")
                result["passed"] = False
            start(1-source)
            recovered = wait(lambda s: any(r["state"] == "active" and r["source_machine_id"] == "pc-" + str(source)
                                           and r["stats"]["device_frames"] > 0 for r in s[source]["routes"]))
            result["fault"]["recovery_seconds"] = time.monotonic()-killed
            result["fault"]["recovered"] = recovered[source]
    except Exception as error:
        result["error"] = str(error)
        raise
    finally:
        # Restore our captures/policies while their helper processes still exist.
        # A deliberate receiver kill above remains the explicit fault test.
        for index in range(2):
            try:
                state = request(index)
                owned = {r["app_id"] for r in state["routes"] if r["source_machine_id"] == "pc-" + str(index) and r["app_id"] in test_apps}
                for app in owned:
                    request(index, "unroute", {"machine_id": "pc-" + str(index), "app_id": app})
            except (OSError, ValueError, urllib.error.URLError):
                pass
        for child in children:
            if child.poll() is None:
                child.kill()
            child.wait(timeout=10)
        for handle in handles:
            handle.close()
        (root / "result.json").write_text(json.dumps(result, indent=2))
        print(root / "result.json", flush=True)
    if not result.get("passed", False):
        print("FAIL: " + "; ".join(result.get("reasons", [result.get("error", "startup failed")]))[:2000])
        raise SystemExit(1)


if __name__ == "__main__":
    main()
