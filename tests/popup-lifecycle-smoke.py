"""Private Wayland nested popup role destruction, ownership and lock fixture."""
import json, os, pathlib, queue, re, shutil, socket, struct, subprocess, sys, threading, time, zlib
binary, root = map(pathlib.Path, sys.argv[1:3])
single = os.environ.get("MYWM_POPUP_TEST_SINGLE") == "1"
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
    def client():
        old=set(windows());p=launch([root/"client"],clientenv,stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=open(root/"client.err","a"),text=True,bufsize=1)
        q=lines(p);get(q,"READY");new=wait(lambda:set(windows())-old);assert len(new)==1,new
        return p,q,new.pop()
    def command(pair,action):
        p,q,_=pair;p.stdin.write(action+"\n");p.stdin.flush();values=get(q,"DONE "+action.split()[0],8);return list(map(int,values[2:]))
    def click(w,pressed):
        x,y,a,b=windows()[w]["rect"]
        ipc("pointer",x=x+max(1,a//3),y=y+max(1,b//3));ipc("button",code=272,pressed=pressed)
    def release():ipc("button",code=272,pressed=False)
    a=client();b=client();aid=a[2];bid=b[2]
    ipc("focus",id=aid);click(aid,True)
    initial=wait(lambda:(v if (v:=command(a,"status"))[0]==0 and v[4] else None))
    outer=command(a,"popup 1 0");assert outer[0]==1,outer;release()
    if not single:
        nested=command(a,"popup 2 1");assert nested[0]==2,nested
        # The role alone is destroyed. Neither wl_surface nor xdg_surface is
        # destroyed, and no new keyboard/mouse event is sent before sampling.
        outer=command(a,"destroy 2");assert outer[0]==1,outer
    root_focus=command(a,"destroy 1");assert root_focus[0]==0,root_focus
    print("ROLE_ONLY_NESTED_RESTORE",outer[0],root_focus[0],flush=True)
    # Key delivery should work on the restored root without a swallowed first key.
    before=command(a,"status")[3];ipc("input_sequence",events=[{"action":"key","code":30,"pressed":True},{"action":"key","code":30,"pressed":False}]);assert command(a,"status")[3]==before+1
    before=command(b,"status")[2];click(bid,True);release();accepted=command(b,"status");assert accepted[0]==0 and accepted[2]==before+1,accepted
    print("ROOT_KEY_AND_OTHER_CLIENT_FIRST_CLICK",flush=True)
    ipc("focus",id=aid);click(aid,True);wait(lambda:command(a,"status")[0]==0);assert command(a,"popup 3 0")[0]==3;release()
    # Internal lock is only inside this isolated compositor's own session.
    # Popup grab must not keep focus on the previous client while locked.
    ipc("lock");locked=command(a,"status");assert locked[0]==-1 and locked[1]==-1,locked
    assert ipc("status")["locked"]
    print("LOCK_DISMISSES_POPUP_FOCUS",flush=True)
    print("POPUP_LIFECYCLE_WAYLAND_PASS",flush=True)
finally:
    for p in reversed(processes):
        if p.poll() is None:p.terminate()
    for p in reversed(processes):
        try:p.wait(timeout=3)
        except subprocess.TimeoutExpired:p.kill();p.wait()
