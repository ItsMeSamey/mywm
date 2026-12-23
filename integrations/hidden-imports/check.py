#!/usr/bin/env python3
"""Run against an isolated instance; never connect to the desktop display."""
import json, os, socket, subprocess, sys, time
from pathlib import Path
root=Path(sys.argv[1]).resolve()
display=sys.argv[2]
fixture=Path(sys.argv[3]).resolve()
assert root.name.startswith("hidden-imports.") and root.is_dir()
runtime=root/"runtime"
assert (runtime/display).is_socket()
def exchange(kind,request=None):
    with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as s:
        s.settimeout(5)
        s.connect(str(runtime/f"mywm-{display}.{kind}"))
        if request is not None: s.sendall(json.dumps(request).encode()+b"\n")
        with s.makefile("rb") as f: return json.load(f)
def ipc(action,**kwargs):
    r=exchange("ctl",dict(action=action,**kwargs))
    assert r["ok"],r
    return r["result"]
def stats(): return exchange("stats")
def until(f,seconds=40):
    deadline=time.monotonic()+seconds
    while time.monotonic()<deadline:
        r=f()
        if r:return r
        time.sleep(.1)
    raise AssertionError("condition timed out")
def snapshot():
    id=ipc("screenshot")["capture_id"]
    p=until(lambda:ipc("screenshot_result",capture_id=id).get("path"))
    return Path(p)
def pixel_count(p):
    raw=subprocess.check_output(["ffmpeg","-v","error","-i",str(p),"-f","rawvideo","-pix_fmt","rgb24","-"])
    return sum(raw[i:i+3]==b"\x2ax\xbb" for i in range(0,len(raw),3))
def check(destroy):
    env=dict(os.environ,XDG_RUNTIME_DIR=str(runtime),WAYLAND_DISPLAY=display)
    log=root/("destroy.log" if destroy else "live.log")
    with log.open("w") as fout:
        proc=subprocess.Popen([str(fixture)]+(["destroy"] if destroy else []),env=env,stdout=fout,stderr=fout)
        try:
            until(lambda:"ATTACH" in log.read_text())
            until(lambda: len(ipc("windows"))==1 and ipc("windows")[0]["rect"] is not None)
            before=pixel_count(snapshot()); assert before>10000,before
            start=stats()["hidden_import_evictions"]
            # A quick switch must not churn the cached import.
            ipc("workspace",workspace=1)
            until(lambda:stats()["mapped"]==0)
            time.sleep(.2)
            ipc("workspace",workspace=0)
            until(lambda:stats()["mapped"]==1)
            assert stats()["hidden_import_evictions"]==start
            ipc("workspace",workspace=1)
            until(lambda:stats()["mapped"]==0)
            first_hidden=time.monotonic()
            if destroy:
                time.sleep(15.5)
                assert stats()["hidden_import_evictions"]==start
            else:
                time.sleep(13.5)
                assert stats()["hidden_import_evictions"]==start
                until(lambda:stats()["hidden_import_evictions"]>start)
                first_delay=time.monotonic()-first_hidden
                assert first_delay >= 14.5
                evictions=stats()["hidden_import_evictions"]
                time.sleep(.5)
                assert stats()["hidden_import_evictions"]==evictions
            assert "RELEASE" not in log.read_text()
            ipc("workspace",workspace=0)
            until(lambda:stats()["mapped"]==1)
            after=pixel_count(snapshot()); assert before==after,(before,after)
            assert log.read_text().count("ATTACH")==1
            if not destroy:
                # Minimize and restore the same committed pixels too.
                id=ipc("windows")[0]["id"]
                prior=stats()["hidden_import_evictions"]
                ipc("minimize",id=id)
                until(lambda:stats()["mapped"]==0)
                second_hidden=time.monotonic()
                time.sleep(18.5)
                assert stats()["hidden_import_evictions"]==prior
                until(lambda:stats()["hidden_import_evictions"]>prior)
                second_delay=time.monotonic()-second_hidden
                assert second_delay >= 19.5
                print(f"ADAPTIVE GRACE {first_delay:.2f}s -> {second_delay:.2f}s",flush=True)
                assert stats()["hidden_import_misses"]>=1
                ipc("focus",id=id)
                until(lambda:stats()["mapped"]==1)
                assert pixel_count(snapshot())==before
                assert log.read_text().count("ATTACH")==1 and "RELEASE" not in log.read_text()
                until(lambda:stats()["hidden_import_misses"]>=2)
            print("HIDDEN RESTORE", "destroyed" if destroy else "live",before,after,"evictions",stats()["hidden_import_evictions"]-start,flush=True)
        finally:
            proc.terminate();proc.wait(timeout=4)
            until(lambda:stats()["windows"]==0)
check(False)
check(True)
