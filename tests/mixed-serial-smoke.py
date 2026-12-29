"""Private real delayed secondary grab serial lifetime regression."""
import json, os, pathlib, queue, re, shutil, socket, struct, subprocess, sys, threading, time, zlib
binary, root = map(pathlib.Path, sys.argv[1:3])
single = os.environ.get("MYWM_POPUP_TEST_SINGLE") == "1"
baseline_negative = os.environ.get("MYWM_POPUP_TEST_BASELINE_NEGATIVE") == "1"
minimize_held_only = os.environ.get("MYWM_POPUP_TEST_MINIMIZE_HELD_ONLY") == "1"
outside_right_only = os.environ.get("MYWM_POPUP_TEST_OUTSIDE_RIGHT_ONLY") == "1"
runtime = root/"runtime"; home=root/"home"
assert len(os.fsencode(runtime/"mywm-wayland-0.ctl")) < 108, "Use a shorter MYWM_TEST_ARTIFACT_ROOT for Unix sockets"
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
    def click(w,pressed,code=272):
        x,y,a,b=windows()[w]["rect"]
        ipc("pointer",x=x+max(1,a//3),y=y+max(1,b//3));ipc("button",code=code,pressed=pressed)
    def release():ipc("button",code=272,pressed=False)
    old=os.getenv("MYWM_MIXED_SERIAL_EXPECT_OLD")=="1"
    a=client();aid=a[2]
    def place(ident):
        x,y,w,h=windows()[ident]["rect"];ipc("pointer",x=x+max(1,w//3),y=y+max(1,h//3))
    def edge(code,pressed):ipc("button",code=code,pressed=pressed)
    def status():return command(a,"status")
    def start():
        ipc("focus",id=aid);place(aid);edge(272,True)
        return status()[4]
    def right():
        before=status()
        edge(273,True);pressed=status();serial=pressed[4]
        assert pressed[10]==before[10]+1 and serial!=before[4],(before,pressed)
        edge(273,False);released=status()
        assert released[11]==before[11]+1 and released[4]==serial,(before,released)
        return serial
    def menu(serial,parent=0,index=1,allowed=False):
        before=status();row=command(a,f"popupserial {index} {parent} {serial}")
        print("MIXED_SERIAL_POPUP",serial,parent,index,before[5],row[5],row[0],row[12],flush=True)
        if allowed:
            assert row[5]==before[5] and row[0]==index,(before,row)
        else:
            assert row[5]==before[5]+1,(before,row)
        return row
    def finish():
        command(a,"clear");edge(272,False)
        # Fresh position on root ensures no popup under next test.
        place(aid)
    first=start();actual=right();assert actual!=first
    menu(actual,allowed=not old)
    if not old:
        # A nested menu may reuse the exact current popup serial. The
        # secondary receipt exception is already consumed, but the active
        # popup's legitimate ownership is not revoked.
        menu(actual,parent=1,index=2,allowed=True)
    finish()
    # Reuse of that consumed (or old rejected) serial cannot authorize a
    # new independent ordinary ClickGrab.
    assert start()!=first
    menu(actual,allowed=False);finish()
    first=start();earlier=right();latest=right();assert latest!=earlier
    menu(earlier,allowed=False);command(a,"clear")
    # Denial of stale serial must not retire the latest genuine receipt.
    menu(latest,allowed=not old);finish()
    first=start();stale=right();edge(272,False)
    assert start()!=first
    menu(stale,allowed=False);finish()
    # Another mapped toplevel belonging to the SAME client cannot borrow
    # an authentic secondary serial from the first toplevel's ClickGrab.
    existing=set(windows());command(a,"second")
    second=wait(lambda:next(iter(set(windows())-existing),None))
    first=start();only_first=right();assert second!=aid
    menu(only_first,parent=4,allowed=False);finish()
    print("MIXED_SECONDARY_RELEASE_BASELINE_CONFIRMED" if old else "MIXED_SECONDARY_RELEASE_REGRESSION_PASS",flush=True)

finally:
    for p in reversed(processes):
        if p.poll() is None:p.terminate()
    for p in reversed(processes):
        try:p.wait(timeout=3)
        except subprocess.TimeoutExpired:p.kill();p.wait()
