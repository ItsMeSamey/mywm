"""Private xdg-shell visibility and Qt exposure fixture."""
import json, os, pathlib, queue, re, shutil, socket, struct, subprocess, sys, threading, time, zlib
binary, root = map(pathlib.Path, sys.argv[1:3])
accounting = len(sys.argv)>3 and sys.argv[3]=="accounting"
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

    def windows():return {w["id"]:w for w in ipc("windows")}
    def gpu_stats():
        with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as sock:
            sock.settimeout(6);sock.connect(str(runtime/f"mywm-{display}.stats"))
            data=json.load(sock.makefile())
        g=data["gpu_resource_accounting"]
        assert g["native_cache_counts"] is None # isolated nested Winit
        assert "not physical VRAM" in g["semantics"]
        assert "drm_fdinfo" in data and "dmabuf_fdinfo" in data and "host_mapping_groups" in data
        return g
    def shm_texture():
        g=gpu_stats();v=g["classes"]["gl_shm_upload"]
        v["definitions"]=g["gl_storage_requests"]["shm_texture_definitions"]
        return v

    p=launch([root/"client"],clientenv,stdin=subprocess.PIPE,stdout=subprocess.PIPE,
             stderr=open(root/"client.err","w"),text=True,bufsize=1)
    q=lines(p);get(q,"READY")
    def cmd(action):
        p.stdin.write(action+"\n");p.stdin.flush()
        return tuple(map(int,get(q,"DONE "+action)[2:]))
    def mapping(pid):
        totals={"maps":0,"capacity_kib":0,"rss_kib":0,"pss_kib":0}
        selected=False
        for line in pathlib.Path(f"/proc/{pid}/smaps").read_text().splitlines():
            if re.match(r"^[0-9a-f]+-[0-9a-f]+ ",line):
                selected="memfd:mywm-synthetic-shm" in line
                if selected:
                    totals["maps"]+=1
                    a,b=line.split()[0].split("-");totals["capacity_kib"]+=(int(b,16)-int(a,16))//1024
            elif selected:
                for key,label in (("rss_kib","Rss:"),("pss_kib","Pss:")):
                    if line.startswith(label):totals[key]+=int(line.split()[1])
        return totals
    def report(tag):
        client=mapping(p.pid);server=mapping(wm.pid)
        print(tag,"CLIENT",client,"SERVER",server,flush=True)
        return client,server
    # Keep every released buffer mapped in the client (just like an
    # oversized retained Qt swapchain), then explicitly destroy spares.
    c,s=report("initial");assert c["maps"]==s["maps"]==0
    if accounting:
        base=shm_texture();assert base["live_handles"]==0
    cmd("make");a=wait(lambda:next(iter(windows()),None))
    ipc("geometry",id=a,x=200,y=100,width=640,height=360)
    wait(lambda:cmd("status")[3]>0)
    c,s=report("one")
    if accounting:
        one=shm_texture()
        assert one["live_handles"]==1 and one["known_bytes"]==640*360*4,one
    for i in range(7):
        before=cmd("status")[3];cmd("retain");wait(lambda:cmd("status")[3]>before)
    c,s=report("eight-retained")
    if accounting:
        eight=shm_texture()
        assert eight["live_handles"]==1 and eight["allocations"]==one["allocations"] and eight["definitions"]==one["definitions"],(eight,one)
    assert c["maps"]==8 and s["maps"]==8,(c,s)
    print("sum of process proportional shared bytes",c["pss_kib"]+s["pss_kib"],flush=True)
    ipc("move_workspace",id=a,workspace=1)
    time.sleep(1);c,s=report("hidden-retained")
    assert c["maps"]==s["maps"]==8
    ipc("workspace",workspace=1);cmd("discard")
    wait(lambda:mapping(wm.pid)["maps"]==1)
    c,s=report("app-retired-spares");assert c["maps"]==s["maps"]==1
    # Repeated new pool attachment with old resources destroyed should not
    # leak. The last current pool has to remain for restore.
    for i in range(20):
        before=cmd("status")[3];cmd("replace");wait(lambda:cmd("status")[3]>before)
    wait(lambda:mapping(wm.pid)["maps"]==1)
    c,s=report("twenty-replacements");assert c["maps"]==s["maps"]==1
    if accounting:
        replaced=shm_texture()
        assert replaced["live_handles"]==1 and replaced["allocations"]==one["allocations"] and replaced["definitions"]==one["definitions"],(replaced,one)
        print("GPU SHM texture reuse 27 new protocol buffers, allocations",one["allocations"],replaced["allocations"],"storage definitions",one["definitions"],replaced["definitions"],flush=True)
    for i in range(8):
        before=cmd("status")[3];cmd("resize");wait(lambda:cmd("status")[3]>before)
        wait(lambda:mapping(wm.pid)["maps"]==1)
        expected=1408 if i%2==0 else 900
        assert mapping(p.pid)["capacity_kib"]==mapping(wm.pid)["capacity_kib"]==expected
    report("eight-resizes")
    if accounting:
        resized=shm_texture()
        assert resized["live_handles"]==1 and resized["allocations"]==replaced["allocations"]+8,(resized,replaced)
        assert resized["releases"]==replaced["releases"]+8
        assert resized["definitions"]==replaced["definitions"]+8
    cmd("destroy");wait(lambda:not windows());wait(lambda:mapping(wm.pid)["maps"]==0)
    report("destroyed")
    for i in range(3):
        cmd("make");wait(lambda:next(iter(windows()),None));cmd("destroy");wait(lambda:not windows())
    wait(lambda:mapping(wm.pid)["maps"]==0)
    c,s=report("three-window-churn");assert c["maps"]==s["maps"]==0
    if accounting:
        final=wait(lambda:(v if (v:=shm_texture())["live_handles"]==0 else None))
        assert final["known_bytes"]==0 and final["allocations"]==final["releases"],final
        print("GPU SHM texture ownership returned to zero after churn",final,flush=True)
        # Diagnostic reads themselves must not create GL resource handles or
        # define storage. Observe a quiet compositor without input or clients.
        idle_before=gpu_stats();time.sleep(1.2);idle_after=gpu_stats()
        assert idle_before["classes"]["gl_shm_upload"]==idle_after["classes"]["gl_shm_upload"]
        assert idle_before["gl_storage_requests"]["shm_texture_definitions"]==idle_after["gl_storage_requests"]["shm_texture_definitions"]
        print("GPU accounting idle SHM allocation and definition counters unchanged",flush=True)
        print("GPU_ACCOUNTING_WAYLAND_PASS",flush=True)
    p.stdin.write("quit\n");p.stdin.flush();p.wait(timeout=3);assert p.returncode==0
    print("SHM_CHURN_PASS",flush=True)
finally:
    for p in reversed(processes):
        if p.poll() is None:p.terminate()
    for p in reversed(processes):
        try:p.wait(timeout=3)
        except subprocess.TimeoutExpired:p.kill();p.wait()
