#!/usr/bin/env python3
"""Actual package IPC/screenshots; all connections restricted to isolated runtime."""
import json, os, socket, subprocess, sys, time
from pathlib import Path
root=Path(sys.argv[1]).resolve(); display=sys.argv[2]; fixture=Path(sys.argv[3]).resolve(); node=sys.argv[4]
assert root.name.startswith("dmabuf-shared-run.") and root.is_dir()
runtime=root/"runtime"
EVICTION_TIMEOUT=float(os.environ.get("MYWM_TEST_EVICTION_TIMEOUT","38"))
BASE_GRACE=float(os.environ.get("MYWM_TEST_BASE_GRACE","15"))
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
def stats():return exchange("stats")
def until(f,seconds=8):
    deadline=time.monotonic()+seconds
    while time.monotonic()<deadline:
        result=f()
        if result:return result
        time.sleep(.075)
    raise AssertionError("condition timed out")
def snapshot():
    ticket=ipc("screenshot")["capture_id"]
    p=Path(until(lambda:ipc("screenshot_result",capture_id=ticket).get("path"))).resolve()
    assert p.is_relative_to(root),p
    probe=json.loads(subprocess.check_output(["ffprobe","-v","error","-select_streams","v:0","-show_entries","stream=width,height","-of","json",str(p)]))
    w,h=map(probe["streams"][0].get,("width","height"))
    rgb=subprocess.check_output(["ffmpeg","-v","error","-i",str(p),"-f","rawvideo","-pix_fmt","rgb24","-"])
    assert len(rgb)==w*h*3
    return rgb,w,h
def aligned_count(data):
    v=memoryview(data)
    return sum(a==42 and b==120 and c==187 for a,b,c in zip(v[::3],v[1::3],v[2::3]))
def count(image, rect=None):
    rgb,w,h=image
    if rect is None:return aligned_count(rgb)
    ox,oy,ow,oh=ipc("outputs")[0]["rect"]
    x,y,rw,rh=rect
    x0=max(0,round((x-ox)*w/ow)+4); x1=min(w,round((x+rw-ox)*w/ow)-4)
    y0=max(0,round((y-oy)*h/oh)+4); y1=min(h,round((y+rh-oy)*h/oh)-4)
    return sum(aligned_count(memoryview(rgb)[(row*w+x0)*3:(row*w+x1)*3]) for row in range(y0,y1))
def windows():return sorted(ipc("windows"),key=lambda w:w["id"])
def mapped():return [w for w in windows() if w["rect"] is not None]
def evictions():return stats()["hidden_import_evictions"]
env=dict(os.environ,XDG_RUNTIME_DIR=str(runtime),WAYLAND_DISPLAY=display,DISPLAY="")
log=root/"fixture.log"
with log.open("w") as fout:
    proc=subprocess.Popen([str(fixture),node],env=env,stdout=fout,stderr=fout)
    try:
        def ready():
            if proc.poll() is not None:
                print(log.read_text(),flush=True)
                if proc.returncode==77:raise SystemExit(77)
                raise AssertionError(f"DMA-BUF client exited {proc.returncode}")
            return "DMABUF_CREATED" in log.read_text() and log.read_text().count("ATTACH ")==2
        until(ready)
        both=until(lambda: mapped() if len(mapped())==2 else None)
        a,b=[w["id"] for w in both]
        before=snapshot()
        pixels=[count(before,w["rect"]) for w in both];assert min(pixels)>10000,pixels
        start=evictions()
        ipc("move_workspace",id=a,workspace=1)
        until(lambda: len(mapped())==1 and mapped()[0]["id"]==b)
        # The current policy preserves the existing deadline while a capture
        # is active; eviction after capture completes is allowed. Exercise
        # screenshots near the first grace deadline without asserting a reset.
        hidden_at=time.monotonic()
        pic=snapshot();assert count(pic,mapped()[0]["rect"])>10000
        if time.monotonic()-hidden_at<BASE_GRACE-1.5:
            assert evictions()==start
        time.sleep(max(0.0,BASE_GRACE-1.0-(time.monotonic()-hidden_at)))
        for _ in range(3):
            pic=snapshot();assert count(pic,mapped()[0]["rect"])>10000
            time.sleep(.3)
        until(lambda:evictions()>start,EVICTION_TIMEOUT)
        retired=evictions()
        assert count(snapshot(),mapped()[0]["rect"])>10000
        time.sleep(.35)
        assert evictions()==retired
        ipc("move_workspace",id=a,workspace=0)
        both=until(lambda: mapped() if len(mapped())==2 else None)
        restored=snapshot()
        assert min(count(restored,w["rect"]) for w in both)>10000
        # Neither client commits again. Hide both and inspect actual captured
        # desktop: no hidden sentinel pixels may leak into screenshot.
        start=evictions()
        ipc("move_workspace",id=a,workspace=1)
        ipc("move_workspace",id=b,workspace=1)
        until(lambda:len(mapped())==0)
        assert count(snapshot())==0
        until(lambda:evictions()>=start+2,EVICTION_TIMEOUT)
        ipc("workspace",workspace=1)
        both=until(lambda: mapped() if len(mapped())==2 else None)
        restored=snapshot()
        assert min(count(restored,w["rect"]) for w in both)>10000
        assert log.read_text().count("ATTACH ")==2
        print("PASS real shared DMA-BUF: one handle, two surfaces, retained visible peer, hidden screenshot isolation, restoration without client reattach",flush=True)
        print(log.read_text(),flush=True)
    finally:
        if proc.poll() is None:
            proc.terminate()
            try:proc.wait(timeout=4)
            except subprocess.TimeoutExpired:proc.kill();proc.wait()
