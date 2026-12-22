"""Silent, isolated daemon lifecycle/resource proofs. No system changes."""
import argparse
import ctypes
from ctypes import wintypes
import json
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import time
import urllib.request


def metrics(child):
    result = json.loads(subprocess.check_output([
        "powershell", "-NoProfile", "-Command",
        f"Get-Process -Id {child.pid} | Select-Object Id,PrivateMemorySize64,WorkingSet64,HandleCount,@{{Name='Threads';Expression={{$_.Threads.Count}}}},@{{Name='CpuSeconds';Expression={{$_.CPU}}}},@{{Name='ThreadCpu';Expression={{@($_.Threads | Select-Object Id,@{{Name='Seconds';Expression={{$_.TotalProcessorTime.TotalSeconds}}}})}}}} | ConvertTo-Json -Compress -Depth 4"
    ], creationflags=subprocess.CREATE_NO_WINDOW, text=True))
    if isinstance(result.get("ThreadCpu"),dict): result["ThreadCpu"]=result["ThreadCpu"]["value"]
    kernel = ctypes.windll.kernel32
    kernel.OpenThread.argtypes = [wintypes.DWORD,wintypes.BOOL,wintypes.DWORD]
    kernel.OpenThread.restype = wintypes.HANDLE
    kernel.GetThreadDescription.argtypes = [wintypes.HANDLE,ctypes.POINTER(ctypes.c_wchar_p)]
    kernel.CloseHandle.argtypes = [wintypes.HANDLE]
    kernel.LocalFree.argtypes = [ctypes.c_void_p]
    for thread in result.get("ThreadCpu",[]):
        handle = kernel.OpenThread(0x0800,False,thread["Id"])
        if handle:
            description=ctypes.c_wchar_p()
            if kernel.GetThreadDescription(handle,ctypes.byref(description))>=0:
                thread["Name"]=description.value
                kernel.LocalFree(ctypes.cast(description,ctypes.c_void_p))
            kernel.CloseHandle(handle)
    return result


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--mode", choices=["idle", "churn", "faults"], required=True)
    parser.add_argument("--backend",choices=["native","null"],default="native")
    parser.add_argument("--seconds", type=int, default=600)
    parser.add_argument("--cycles", type=int, default=200)
    parser.add_argument("--base-port", type=int, default=51412)
    args = parser.parse_args()
    if not 1 <= args.seconds <= 3600 or not 1 <= args.cycles <= 10000 or not 1024 <= args.base_port <= 65520:
        parser.error("Use positive durations/cycles and a base port from 1024 to 65520")
    target = Path(os.environ["CARGO_TARGET_DIR"])
    root = target / "proof" / (time.strftime("%Y%m%d-%H%M%S") + "-" + args.mode + "-" + str(os.getpid()))
    root.mkdir(parents=True)
    binary = root / "audio-routed.exe"
    shutil.copy2(target / "release" / "audio-routed.exe", binary)
    address = subprocess.check_output(["tailscale", "ip", "-4"], text=True).strip()
    ports = [args.base_port, args.base_port+10]
    app_id = "test:resume-music" if args.mode=="faults" else "test:music"
    children = []
    logs = []
    result = {"mode":args.mode,"physical_machines":1,"backend":args.backend+" DigitalSilence", "cycles":[], "root":str(root),"binary_sha256":hashlib.sha256(binary.read_bytes()).hexdigest()}
    def start(i):
        if shutil.disk_usage("D:/any-app-any-speaker-work").free < 10*1024**3:
            raise RuntimeError("D: below 10 GiB")
        directory = root / str(i); directory.mkdir(exist_ok=True)
        log = (directory/"daemon.log").open("a"); logs.append(log)
        command = [str(binary), "--id", f"endurance-{i}", "--data-dir", str(directory),
                   "--api-port", str(ports[i]), "--control-port", str(ports[i]-2), "--media-port", str(ports[i]-1),
                   "--local-peer", f"endurance-{1-i}:{ports[1-i]-2}:{ports[1-i]-1}", "--test-source", "--verify", "--backend",args.backend]
        if args.mode == "faults": command += ["--test-events", str(directory/"events.json")]
        env = dict(os.environ);env["APPDATA"] = str(directory/"isolated-appdata")
        child = subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=log, stderr=log, env=env,
                                 creationflags=subprocess.CREATE_NO_WINDOW | subprocess.NORMAL_PRIORITY_CLASS)
        children.append(child); return child
    def request(i, path="state", body=None):
        token = (root/str(i)/"api-token").read_text().strip()
        req = urllib.request.Request(f"http://127.0.0.1:{ports[i]}/v1/{path}",
            data=None if body is None else json.dumps(body).encode(),
            headers={"Authorization":"Bearer "+token,"Content-Type":"application/json"})
        with urllib.request.urlopen(req,timeout=5) as response: return json.load(response)
    def wait(predicate, seconds=30):
        deadline=time.monotonic()+seconds
        while time.monotonic()<deadline:
            try:
                if predicate(): return
            except (OSError,ValueError): pass
            time.sleep(.05)
        for i in [0,1]:
            try: (root/f"timeout-state-{i}.json").write_text(json.dumps(request(i),indent=2))
            except OSError: pass
        raise RuntimeError("Timed out waiting for daemon state")
    def route():
        request(0,"route",{"machine_id":"endurance-0","app_id":app_id,"destination_machine_id":"endurance-1","profile":"listen"})
    def ready():
        state=request(0); levels=request(1,"levels")
        return (len(state["routes"])==1 and state["routes"][0]["state"]=="active"
                and any(r["stats"]["verifier_checked_frames"]>1000
                        and r["stats"].get("stream_id")==state["routes"][0]["stats"].get("stream_id")
                        and (r["stats"].get("engine") or {}).get("rendered_frames",0)>6000
                        for r in levels["routes"]))
    def unroute():
        request(0,"unroute",{"machine_id":"endurance-0","app_id":app_id})
        wait(lambda: not request(0)["routes"] and not request(1)["routes"])
    def check():
        levels=request(1,"levels")
        stats=levels["routes"][0]["stats"]
        if stats["verifier_errors"] or stats["device_tap_errors"]:
            raise RuntimeError("Verification failed: "+json.dumps(stats))
        return stats
    try:
        a=start(0)
        wait(lambda: bool(request(0)))
        if args.mode == "idle":
            time.sleep(2)
            result["start"]=metrics(a); started=time.monotonic()
            while time.monotonic()-started<args.seconds: time.sleep(min(5,args.seconds-(time.monotonic()-started)))
            result["end"]=metrics(a); result["seconds"]=time.monotonic()-started
            result["cpu_percent_of_one_core"]=100*(result["end"]["CpuSeconds"]-result["start"]["CpuSeconds"])/result["seconds"]
            result["idle_cpu_budget_passed"]=result["cpu_percent_of_one_core"]<2
            if not result["idle_cpu_budget_passed"]: raise RuntimeError("Idle CPU exceeds 2% of one core")
        else:
            b=start(1)
            wait(lambda: any(m["id"]=="endurance-1" and m["connected"] for m in request(0)["machines"]))
            route();wait(ready);time.sleep(1);check();unroute();time.sleep(2)
            result["start"]=[metrics(a),metrics(b)]
            if args.mode == "churn":
                for cycle in range(args.cycles):
                    route();wait(ready);stats=check();unroute()
                    result["cycles"].append({"cycle":cycle,"checked_frames":stats["verifier_checked_frames"],"verifier_errors":stats["verifier_errors"]})
                    if cycle%20==0: print("cycles",cycle,flush=True)
                time.sleep(2)
                result["end"]=[metrics(a),metrics(b)]
                for before,after in zip(result["start"],result["end"]):
                    for key,allowance in [("PrivateMemorySize64",16*1024**2),("HandleCount",8),("Threads",2)]:
                        if after[key]-before[key]>allowance: raise RuntimeError(f"Resource growth {key}: {before[key]} -> {after[key]}")
                route();wait(ready);before=[metrics(a),metrics(b)];started=time.monotonic();time.sleep(args.seconds)
                after=[metrics(a),metrics(b)];elapsed=time.monotonic()-started
                result["active_cpu"]=[100*(y["CpuSeconds"]-x["CpuSeconds"])/elapsed for x,y in zip(before,after)]
                result["active_stats"]=check()
            else:
                route();wait(ready)
                def event(i, **values):
                    values["serial"]=time.monotonic_ns()
                    (root/str(i)/"events.json").write_text(json.dumps(values))
                for duration in [100,300,900,1500]:
                    event(0,send_stall_ms=duration);time.sleep(duration/1000+2);wait(ready);result["cycles"].append({"stall_ms":duration,"stats":check()});print("stall",duration,flush=True)
                for i in [0,1]:
                    event(i,power="sleep");wait(lambda: request(0)["routes"][0]["state"]=="fallback")
                    started=time.monotonic();event(i,power="wake");wait(ready);result["cycles"].append({"sleep_side":i,"recovery_seconds":time.monotonic()-started,"stats":check()});print("sleep",i,flush=True)
                # A fake discovery report removes the local tailnet identity
                # for 30 s; no interface or Tailscale service is changed.
                reopens_before=request(0,"levels")["routes"][0]["stats"]["transport"].get("sender_socket_reopens",0)
                original = request(0)["machines"]
                disappeared = json.loads(json.dumps(original))
                for machine in disappeared:
                    if machine["is_self"]: machine["online"] = False
                event(0, discovery=disappeared)
                wait(lambda: request(0)["routes"][0]["state"]=="fallback",10)
                streams=set(); started=time.monotonic()
                while time.monotonic()-started<30:
                    state=request(0)
                    assert len(state["routes"])==1
                    assert state["routes"][0]["state"]=="fallback", "offline discovery allowed a route to restart"
                    stream=state["routes"][0]["stats"].get("stream_id")
                    if stream: streams.add(stream)
                    time.sleep(.25)
                event(0, discovery=original);wait(ready,90)
                network_stats=check()
                assert len(streams)<=4, "restart storm during fake network outage"
                reopens_after=request(0,"levels")["routes"][0]["stats"]["transport"].get("sender_socket_reopens",0)
                assert reopens_after-reopens_before<=2, "socket reopen storm"
                result["network_socket_reopens"]=reopens_after-reopens_before
                result["network"]={"simulated_outage_seconds":30,"streams_during_outage":len(streams),"recovery_seconds":time.monotonic()-started-30,"stats":network_stats}
                print("network recovered",flush=True)
                # Alternate killed sides (40 cycles gives 20 per side). Timestamp precedes kill;
                # wait() confirms the actual child has exited before polling fallback.
                for cycle in range(args.cycles):
                    i=cycle%2; child=a if i==0 else b
                    started=time.monotonic();child.kill();child.wait(timeout=5);killed=time.monotonic()
                    if i==1: wait(lambda: request(0)["routes"][0]["state"]=="fallback",10)
                    fallback=time.monotonic();replacement=start(i)
                    if i==0:a=replacement
                    else:b=replacement
                    wait(ready,90);time.sleep(.4);stats=check()
                    result["cycles"].append({"restart_side":i,"cycle":cycle,"kill_wait_seconds":killed-started,"fallback_since_kill_seconds":fallback-started if i==1 else None,"recovery_seconds":time.monotonic()-started,"stats":stats})
                    print("restart",cycle,flush=True)
                result["end"]=[metrics(a),metrics(b)]
        result["passed"]=True
    except Exception as error:
        result["passed"]=False; result["error"]=str(error)
        raise
    finally:
        for child in children:
            if child.poll() is None: child.kill();child.wait(timeout=5)
        for log in logs:log.close()
        (root/"results.json").write_text(json.dumps(result,indent=2))
        print(root/"results.json",flush=True)

if __name__=="__main__":main()
