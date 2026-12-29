"""Private xdg-shell visibility and Qt exposure fixture."""
import json, os, pathlib, queue, re, shutil, socket, struct, subprocess, sys, threading, time, zlib
binary, root = map(pathlib.Path, sys.argv[1:])
runtime = root/"runtime"; home=root/"home"
for p in (runtime,home,root/"config",root/"data",root/"cache"):
    p.mkdir(mode=0o700,exist_ok=True)
weston_prefix=os.environ.get("MYWM_TEST_WESTON_PREFIX")
if weston_prefix:
    base=pathlib.Path(weston_prefix)
    backend=next((base/"lib").rglob("headless-backend.so"))
    modules=backend.parent
    weston_bin=base/"bin/weston"
else:
    weston_bin=shutil.which("weston")
    assert weston_bin,"set MYWM_TEST_WESTON_PREFIX or install Weston before private fixture"
env=dict(os.environ,HOME=str(home),XDG_RUNTIME_DIR=str(runtime),XDG_CONFIG_HOME=str(root/"config"),
         XDG_DATA_HOME=str(root/"data"),XDG_CACHE_HOME=str(root/"cache"),
         DBUS_SESSION_BUS_ADDRESS=f"unix:path={runtime}/no-session-bus",DBUS_SYSTEM_BUS_ADDRESS=f"unix:path={runtime}/no-system-bus",LIBGL_ALWAYS_SOFTWARE="1",LP_NUM_THREADS="1",
         __EGL_VENDOR_LIBRARY_FILENAMES="/usr/share/glvnd/egl_vendor.d/50_mesa.json")
env.pop("DISPLAY",None);env.pop("WAYLAND_DISPLAY",None);env.pop("WAYLAND_SOCKET",None)
processes=[]
def launch(command,env,**kw):
    p=subprocess.Popen(command,env=env,**kw);processes.append(p);return p
def wait(predicate,timeout=8):
    deadline=time.monotonic()+timeout
    while time.monotonic()<deadline:
        result=predicate()
        if result:return result
        time.sleep(.03)
    raise AssertionError("timeout")
def lines(proc):
    q=queue.Queue()
    def read():
        for x in proc.stdout:q.put(x.strip())
        q.put(None)
    threading.Thread(target=read,daemon=True).start();return q
def get(q,what,timeout=6):
    line=q.get(timeout=timeout)
    assert line and line.startswith(what),(what,line)
    return line.split()
isolated_capture=os.getenv("MYWM_TEST_FOCUS_CAPTURE")=="1"
if isolated_capture:
    config=root/"config"/"mywm";config.mkdir(mode=0o700)
    (config/"focus.conf").write_text("retain_workspace_focus = true\n")
try:
    we=dict(env)
    if weston_prefix:
        we.update(LD_LIBRARY_PATH=f"{base}/lib:{base}/lib/weston",
            WESTON_MODULE_MAP=f"headless-backend.so={backend};pixman-renderer.so={modules}/pixman-renderer.so;kiosk-shell.so={base}/lib/weston/kiosk-shell.so")
    weston=launch([weston_bin,"--backend=headless","--renderer=pixman","--shell=kiosk","--socket=transient-parent","--width=1280","--height=720","--no-config","--idle-time=0",f"--log={root}/weston.log"],we,stdout=open(root/"weston-start.log","w"),stderr=subprocess.STDOUT)
    wait(lambda:(runtime/"transient-parent").is_socket())
    wm=launch([binary],dict(env,WAYLAND_DISPLAY="transient-parent"),stdout=open(root/"wm.log","w"),stderr=subprocess.STDOUT)
    def ctl_ready():
        log=(root/"wm.log").read_text(errors="replace")
        m=re.search(r"mywm nested socket: ([^\s]+)",log)
        return m.group(1) if m and (runtime/f"mywm-{m.group(1)}.ctl").is_socket() else None
    display=wait(ctl_ready,12);clientenv=dict(env,WAYLAND_DISPLAY=display)
    ctl=runtime/f"mywm-{display}.ctl"
    def ipc(action,**args):
        with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as s:
            s.settimeout(3);s.connect(str(ctl));s.sendall(json.dumps(dict(action=action,**args)).encode()+b"\n")
            reply=json.loads(s.makefile().readline())
        assert reply["ok"],reply
        return reply["result"]
    def png_rgb(path,x,y):
        data=path.read_bytes();assert data[:8]==b"\x89PNG\r\n\x1a\n"
        off=8;compressed=bytearray()
        while off+12<=len(data):
            n=struct.unpack_from(">I",data,off)[0];tag=data[off+4:off+8];payload=data[off+8:off+8+n];off+=n+12
            if tag==b"IHDR":
                width,height,bits,color,_,_,interlace=struct.unpack(">IIBBBBB",payload)
                assert bits==8 and color in (2,6) and not interlace and 0<=x<width and 0<=y<height
            elif tag==b"IDAT":compressed.extend(payload)
            elif tag==b"IEND":break
        components=3 if color==2 else 4
        stride=width*components;raw=zlib.decompress(compressed);prev=bytearray(stride)
        def paeth(a,b,c):
            p=a+b-c;pa,pb,pc=abs(p-a),abs(p-b),abs(p-c)
            return a if pa<=pb and pa<=pc else b if pb<=pc else c
        for row in range(y+1):
            i=row*(stride+1);kind=raw[i];cur=bytearray(raw[i+1:i+1+stride])
            assert kind<=4
            if kind:
                for j in range(stride):
                    a=cur[j-components] if j>=components else 0;b=prev[j];c=prev[j-components] if j>=components else 0
                    delta=a if kind==1 else b if kind==2 else (a+b)//2 if kind==3 else paeth(a,b,c)
                    cur[j]=(cur[j]+delta)&255
            prev=cur
        return list(prev[x*components:x*components+3])

    def windows():return {w["id"]:w for w in ipc("windows")}
    def client(version=6, workspace=None):
        e=dict(clientenv)
        if workspace is not None:e["MYWM_LAUNCH_WORKSPACE"]=str(workspace)
        p=launch([root/"client",str(version)],e,stdin=subprocess.PIPE,stdout=subprocess.PIPE,
                 stderr=open(root/"client.err","a"),text=True,bufsize=1)
        q=lines(p);ready=get(q,"READY")
        assert int(ready[1])==version,ready
        return p,q
    def cmd(p,q,action,index=0):
        p.stdin.write(f"{action} {index}\n");p.stdin.flush()
        values=get(q,"DONE "+action)
        fields=["index","suspended","activated","configs","changes","frames","releases","attaches","width","height"]
        return dict(zip(fields,map(int,values[2:])))
    def stop(p):
        p.stdin.write("quit\n");p.stdin.flush();p.wait(timeout=3)
        assert p.returncode==0
        wait(lambda:not windows())
    def make(p,q,i):
        before=set(windows());value=cmd(p,q,"make",i)
        new=wait(lambda:set(windows())-before);assert len(new)==1,new
        return new.pop(),value
    def shot(id):
        x,y,w,h=windows()[id]["rect"]
        cap=ipc("screenshot")["capture_id"]
        path=pathlib.Path(wait(lambda:ipc("screenshot_result",capture_id=cap).get("path"))).resolve()
        assert path.is_relative_to(root.resolve()),path
        return png_rgb(path,x+w//2,y+h//2)
    if isolated_capture:
        assert ipc("status")["retain_workspace_focus"]
        def switch():
            for key,down in ((125,True),(31,True),(31,False),(125,False)):
                ipc("key",code=key,pressed=down)
        def geometry(id,x,y):
            ipc("geometry",id=id,x=x,y=y,width=320,height=220)
            wait(lambda:windows()[id]["rect"]==[x,y,320,220])
        def expected(id,channel):
            return wait(lambda:(rgb if (rgb:=shot(id))[channel]>max(rgb[i] for i in range(3) if i!=channel)+100 else None))
        p,q=client();a,_=make(p,q,0);geometry(a,100,100)
        red=expected(a,0);a0=cmd(p,q,"status",0)
        switch();wait(lambda:ipc("status")["bank"]=="special")
        hidden=wait(lambda:(v if (v:=cmd(p,q,"status",0))["suspended"] else None))
        cmd(p,q,"frame",0)
        b,qb=client();bid,_=make(b,qb,1);geometry(bid,100,100)
        green=expected(bid,1);assert cmd(p,q,"status",0)["frames"]==hidden["frames"]
        switch();wait(lambda:ipc("status")["bank"]=="normal")
        resumed=wait(lambda:(v if not (v:=cmd(p,q,"status",0))["suspended"] and v["frames"]>hidden["frames"] else None))
        assert resumed["attaches"]==hidden["attaches"]
        red2=expected(a,0);assert red==red2
        assert cmd(b,qb,"status",1)["suspended"] and windows()[bid]["rect"] is None
        # The real window may move to another bank without migrating its
        # immutable home backend. Both independent raw IDs coexist.
        ipc("move_workspace",id=bid,bank="normal",slot=1)
        geometry(bid,500,100)
        mixed_red=expected(a,0);mixed_green=expected(bid,1)
        assert mixed_red==red and mixed_green==green,(mixed_red,mixed_green,red,green)
        print("INDEPENDENT_CAPTURE_VISIBLE_BANK_AND_MIXED_HOME_PIXELS_PASS",red,green,red2,mixed_red,mixed_green,flush=True)
        for proc in (p,b):
            proc.stdin.write("quit\n");proc.stdin.flush();proc.wait(timeout=3);assert proc.returncode==0
        wait(lambda:not windows());sys.exit(0)
    if os.environ.get("MYWM_TEST_PIXEL_METADATA") == "1":
        p,q=client();a,initial=make(p,q,0)
        rgb=shot(a);assert rgb[0]>rgb[1]+100 and rgb[0]>rgb[2]+100,rgb
        cmd(p,q,"metadata",0)  # committed change, destroy, and rebind advisory type
        cmd(p,q,"shm",0)
        rgb=shot(a);assert rgb[2]>rgb[0]+100 and rgb[2]>rgb[1]+100,rgb
        cmd(p,q,"pixel",0)
        rgb=shot(a);assert rgb[1]>rgb[0]+100 and rgb[1]>rgb[2]+100,rgb
        ipc("move_workspace",id=a,workspace=1)
        hidden=wait(lambda:(v if (v:=cmd(p,q,"status",0))["suspended"] else None))
        ipc("workspace",workspace=1)
        resumed=wait(lambda:(v if not (v:=cmd(p,q,"status",0))["suspended"] else None))
        assert resumed["attaches"]==hidden["attaches"],(hidden,resumed)
        rgb=shot(a);assert rgb[1]>rgb[0]+100 and rgb[1]>rgb[2]+100,rgb
        stop(p)
        print("SINGLE_PIXEL_CONTENT_TYPE PASS scaled/rotated solid-color buffer, SHM transition, hidden restore and committed advisory metadata",flush=True)
        raise SystemExit(0)
    p,q=client();a,initial=make(p,q,0);b,_=make(p,q,1)
    ipc("focus",id=b)
    a0=cmd(p,q,"status",0);b0=cmd(p,q,"status",1)
    assert not a0["activated"] and b0["activated"] and not a0["suspended"] and not b0["suspended"],(a0,b0)
    assert a0["changes"]==b0["changes"]==0
    # Unfocused but visible stays live; focus does not gate frame callbacks.
    cmd(p,q,"frame",0)
    wait(lambda:cmd(p,q,"status",0)["frames"]>a0["frames"])
    # Explicit float fixes geometry across workspaces; a successful restore
    # must reuse the current client attachment, not synthesize a new one.
    ipc("geometry",id=a,x=100,y=100,width=320,height=220)
    wait(lambda:cmd(p,q,"status",0)["width"]==320)
    rgb=shot(a);assert rgb[0]>rgb[1]+100,rgb
    ipc("move_workspace",id=a,workspace=1)
    hidden=wait(lambda:(v if (v:=cmd(p,q,"status",0))["suspended"] else None))
    assert hidden["changes"]==1 and windows()[a]["rect"] is None
    assert not cmd(p,q,"status",1)["suspended"]
    cmd(p,q,"frame",0)
    time.sleep(.4)
    check=cmd(p,q,"status",0)
    assert check["frames"]==hidden["frames"] and check["configs"]==hidden["configs"],(check,hidden)
    # Restore without replacing a same-sized attachment; old exact
    # red pixels and the pending frame callback both become usable.
    ipc("workspace",workspace=1)
    resumed=wait(lambda:(v if not (v:=cmd(p,q,"status",0))["suspended"] and v["frames"]>hidden["frames"] else None))
    assert resumed["changes"]==2 and resumed["attaches"]==hidden["attaches"],(resumed,hidden)
    assert cmd(p,q,"status",1)["suspended"]
    rgb=shot(a);assert rgb[0]>rgb[1]+100,rgb
    print("workspace hide/restore frames, pixels, config transitions",hidden,resumed,rgb,flush=True)
    # Minimize and restore via compositor IPC. Repeated idle status must
    # not generate more configure events; no frame callback while hidden.
    ipc("minimize",id=a)
    minimized=wait(lambda:(v if (v:=cmd(p,q,"status",0))["suspended"] else None))
    assert minimized["changes"]==3
    cmd(p,q,"frame",0);time.sleep(.35)
    assert cmd(p,q,"status",0)["frames"]==minimized["frames"]
    ipc("focus",id=a)
    restored=wait(lambda:(v if not (v:=cmd(p,q,"status",0))["suspended"] and v["frames"]>minimized["frames"] else None))
    assert restored["changes"]==4
    print("minimize restore",minimized,restored,flush=True)
    # Null-buffer unmap/remap on same native toplevel. Its initial state
    # must not inherit an old suspended flag, never send premature config.
    ipc("move_workspace",id=a,workspace=0)
    wait(lambda:cmd(p,q,"status",0)["suspended"])
    cmd(p,q,"unmap",0);wait(lambda:a not in windows())
    ipc("workspace",workspace=0)
    cmd(p,q,"remap",0)
    wait(lambda:a in windows() and windows()[a]["rect"])
    assert not cmd(p,q,"status",0)["suspended"]
    stop(p)
    # First configure on an inactive launch workspace carries the hint.
    p,q=client(workspace=1);a,value=make(p,q,0)
    assert value["suspended"] and value["changes"]==1 and windows()[a]["rect"] is None,value
    ipc("workspace",workspace=1)
    wait(lambda:not cmd(p,q,"status",0)["suspended"])
    stop(p);ipc("workspace",workspace=0)
    # Pre-v6 client gets no unsupported enum or extension configure merely
    # from hiding. Its pending frame still waits until it is visible again.
    p,q=client(5);a,_=make(p,q,0)
    ipc("move_workspace",id=a,workspace=1)
    value=cmd(p,q,"status",0);assert value["suspended"]==0 and value["changes"]==0
    cmd(p,q,"frame",0);time.sleep(.35)
    assert cmd(p,q,"status",0)["frames"]==value["frames"]
    ipc("workspace",workspace=1)
    wait(lambda:cmd(p,q,"status",0)["frames"]>value["frames"])
    stop(p);ipc("workspace",workspace=0)
    # Qt's exposed state is a distinct contract from focused and visible.
    # A platform plugin that ignores suspended is reported as such, not
    # mislabeled as compositor failure or claimed exposure support.
    qt=launch([root/"qt-client"],dict(clientenv,QT_QPA_PLATFORM="wayland",MYWM_TEST_QT_TRIM="1"),stdout=subprocess.PIPE,
        stderr=open(root/"qt.err","w"),text=True,bufsize=1)
    q=lines(qt)
    a=wait(lambda:next(iter(windows()),None))
    def qt_value(timeout=2):
        end=time.monotonic()+timeout
        while time.monotonic()<end:
            line=q.get(timeout=max(.01,end-time.monotonic()))
            assert line is not None
            if line.startswith("QT "):return tuple(map(int,line.split()[1:]))
        raise AssertionError("no Qt exposure sample")
    def qt_until(pred,secs=3):
        end=time.monotonic()+secs;v=None
        while time.monotonic()<end:
            v=qt_value()
            if pred(v):return v
        return v
    def shared_pools(pid):
        # Only our synthetic client/compositor process. Shared pool RSS and
        # proportional PSS are different accounting views of the same pages.
        result={"maps":0,"capacity_kib":0,"rss_kib":0,"pss_kib":0}
        is_pool=False
        for line in pathlib.Path(f"/proc/{pid}/smaps").read_text().splitlines():
            if re.match(r"^[0-9a-f]+-[0-9a-f]+ ",line):
                is_pool="memfd:" in line or "/dev/shm/" in line
                if is_pool:
                    result["maps"]+=1
                    lo,hi=line.split()[0].split("-")
                    result["capacity_kib"]+=(int(hi,16)-int(lo,16))//1024
            elif is_pool:
                if line.startswith("Rss:"):result["rss_kib"]+=int(line.split()[1])
                elif line.startswith("Pss:"):result["pss_kib"]+=int(line.split()[1])
        return result
    shown=qt_until(lambda v:v[0] and v[1] and v[3]>0)
    assert shown[0] and shown[3]>0,shown
    for _ in range(4):shown=qt_value()
    shown_pool=shared_pools(qt.pid);shown_wm=shared_pools(wm.pid)
    ipc("move_workspace",id=a,workspace=1)
    hidden=qt_until(lambda v:not v[0] and not v[1])
    for _ in range(4):later=qt_value()
    hidden_pool=shared_pools(qt.pid);hidden_wm=shared_pools(wm.pid)
    print("QT_EXPOSURE", "SUPPORTED" if hidden[0]==0 and later[0]==0 else "IGNORED",
        "shown",shown,"hidden",hidden,"settled",later,flush=True)
    print("QT_PUBLIC_BACKING_RESIZE_POOL",shown_pool,hidden_pool,
        "WM_MAPPING",shown_wm,hidden_wm,flush=True)
    ipc("workspace",workspace=1)
    shown2=qt_until(lambda v:v[0] and v[3]>later[3])
    assert shown2[0] and shown2[3]>later[3],shown2
    rgb=shot(a);assert rgb[2]>rgb[0]+80,rgb
    print("Qt restored exposure and painting",shown2,"RGB",rgb,
        "resumed_pools",shared_pools(qt.pid),flush=True)
    print("VISIBILITY_WAYLAND_PASS",flush=True)
finally:
    for p in reversed(processes):
        if p.poll() is None:p.terminate()
    for p in reversed(processes):
        try:p.wait(timeout=3)
        except subprocess.TimeoutExpired:p.kill();p.wait()
