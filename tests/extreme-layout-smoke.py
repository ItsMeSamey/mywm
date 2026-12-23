"""Private extreme-size output/geometry fixture. No KMS or user desktop."""
import json, os, pathlib, queue, re, shutil, socket, struct, subprocess, sys, threading, time, zlib
binary, root = map(pathlib.Path, sys.argv[1:3])
requested_w,requested_h=map(int,sys.argv[3:5]);mode=sys.argv[5]
# Larger output geometry is exercised by the pure Rust cases. Bound actual
# software scanout and the per-pixel grid oracle before any fixture launch.
assert 1 <= requested_w <= 16384 and 1 <= requested_h <= 16384
assert requested_w*requested_h <= 1024*1024
assert mode in ("settings","panel","grid")
if mode=="grid":assert requested_w*requested_h <= 4096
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
         XDG_DATA_HOME=str(root/"data"),XDG_CACHE_HOME=str(root/"cache"),XDG_STATE_HOME=str(root/"state"),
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
try:
    we=dict(env)
    if weston_prefix:
        we.update(LD_LIBRARY_PATH=f"{base}/lib:{base}/lib/weston",
            WESTON_MODULE_MAP=f"headless-backend.so={backend};pixman-renderer.so={modules}/pixman-renderer.so;kiosk-shell.so={base}/lib/weston/kiosk-shell.so")
    weston=launch([weston_bin,"--backend=headless","--renderer=pixman","--shell=kiosk","--socket=transient-parent",f"--width={requested_w}",f"--height={requested_h}","--no-config","--idle-time=0",f"--log={root}/weston.log"],we,stdout=open(root/"weston-start.log","w"),stderr=subprocess.STDOUT)
    wait(lambda:(runtime/"transient-parent").is_socket())
    wm=launch([binary]+(["--preview-settings"] if mode=="settings" else ["--preview-panel"] if mode=="panel" else []),dict(env,WAYLAND_DISPLAY="transient-parent"),stdout=open(root/"wm.log","w"),stderr=subprocess.STDOUT)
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
    def stats():
        with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as s:
            s.settimeout(5);s.connect(str(runtime/f"mywm-{display}.stats"));return json.loads(s.makefile().read())
    def windows():return {w["id"]:w for w in ipc("windows")}
    def output():return ipc("outputs")[0]["rect"]
    actual=wait(lambda:(r if (r:=output())[2:]==[requested_w,requested_h] else None),8)
    print("EXTREME_OUTPUT",actual,mode,flush=True)
    def shot():
        ticket=ipc("screenshot")["capture_id"];path=pathlib.Path(wait(lambda:ipc("screenshot_result",capture_id=ticket).get("path"))).resolve()
        assert path.is_relative_to(root.resolve()),path
        with path.open("rb") as f:header=f.read(24)
        assert header[:8]==b"\x89PNG\r\n\x1a\n" and tuple(struct.unpack_from(">II",header,16))==(requested_w,requested_h),header
    if mode in ("settings","panel"):
        # Render the real tiny settings or tall-narrow history before sending
        # input. The old settings path attempted a zero-sized Pixmap and the
        # old extreme history path could allocate hundreds of MiB.
        shot();s=stats();memory=s["gpu_resource_accounting"]["classes"]["gl_memory_upload"]["known_bytes"]
        assert 0<memory<=64*1024*1024,memory
        print("EXTREME_UI_RASTER_LOGICAL_BYTES",memory,flush=True)
        ipc("input_sequence",events=[{"action":"key","code":1,"pressed":True},{"action":"key","code":1,"pressed":False}])
    clients=[]
    def client():
        p=launch([root/"client"],clientenv,stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=open(root/"client.err","a"),text=True,bufsize=1)
        q=lines(p);get(q,"READY");clients.append((p,q));return p,q
    def cmd(c,name):
        p,q=c;p.stdin.write(name+"\n");p.stdin.flush();return get(q,"DONE "+name,10)
    def create(c,name):
        before=set(windows());value=cmd(c,name);new=wait(lambda:set(windows())-before);assert len(new)==1,new
        return new.pop(),value
    def tile(id):
        row=windows()[id];x,y,w,h=row["rect"];assert w>0 and h>0 and x>=0 and y>=0 and x+w<=requested_w and y+h<=requested_h,row
        return (x,y,w,h)
    main_client=client();main,val=create(main_client,"main");assert int(val[2])>0 and int(val[3])>0,val
    if mode=="grid":
        # Five actual independent windows exceed a tiny vertical master-stack
        # capacity. Pure tests cover all possible 1..12 pixel combinations.
        ids=[main]
        for _ in range(4):
            c=client();id,val=create(c,"main");ids.append(id);assert int(val[2])>0 and int(val[3])>0,val
        seen=set()
        for id in ids:
            x,y,w,h=tile(id);pixels={(a,b) for a in range(x,x+w) for b in range(y,y+h)}
            if len(ids)<=requested_w*requested_h:assert not (seen&pixels),(id,windows())
            seen|=pixels
        print("TINY_GRID_POSITIVE_NONOVERLAP",[tile(id) for id in ids],flush=True)
    else:
        tile(main);child,val=create(main_client,"pre");row=windows()[child]
        assert row["floating"] and row["parent"]==main and row["rect"][2]>0 and row["rect"][3]>0,row
        x,y,w,h=row["rect"];assert 0<=x<requested_w and 0<=y<requested_h,row
        # Natural dialogue dimensions may exceed a tiny screen. Do not
        # impose an arbitrary artificial minimum on the parent tile.
        ipc("minimize",id=main);wait(lambda:windows()[main]["rect"] is None and windows()[child]["rect"] is None)
        ipc("focus",id=main);wait(lambda:windows()[main]["rect"] and windows()[child]["rect"])
        tile(main);assert windows()[child]["parent"]==main
        cmd(main_client,"popup");cmd(main_client,"destroy-popup");shot()
        print("TINY_PARENT_MINIMIZE_FLOAT_POPUP",windows()[main],windows()[child],flush=True)
    for p,q in clients:p.stdin.write("quit\n");p.stdin.flush();p.wait(timeout=5);assert p.returncode==0
    print("EXTREME_WAYLAND_PASS",requested_w,requested_h,mode,flush=True)
finally:
    for p in reversed(processes):
        if p.poll() is None:p.terminate()
    for p in reversed(processes):
        try:p.wait(timeout=3)
        except subprocess.TimeoutExpired:p.kill();p.wait()
