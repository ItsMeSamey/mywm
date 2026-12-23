"""Private native Wayland primary selection, Qt middle click and stale-offer guard."""
import json,os,pathlib,queue,re,shutil,socket,subprocess,sys,threading,time
binary,root=map(pathlib.Path,sys.argv[1:3]);runtime=root/"runtime";home=root/"home"
for p in (runtime,home,root/"config",root/"data",root/"cache"):
    p.mkdir(mode=0o700,exist_ok=True)
prefix=os.getenv("MYWM_TEST_WESTON_PREFIX")
if prefix:
    base=pathlib.Path(prefix);backend=next((base/"lib").rglob("headless-backend.so"));modules=backend.parent
    weston_bin=base/"bin/weston"
else:
    weston_bin=shutil.which("weston");assert weston_bin
env=dict(os.environ,HOME=str(home),XDG_RUNTIME_DIR=str(runtime),XDG_CONFIG_HOME=str(root/"config"),
         XDG_DATA_HOME=str(root/"data"),XDG_CACHE_HOME=str(root/"cache"),
         DBUS_SESSION_BUS_ADDRESS=f"unix:path={runtime}/no-session-bus",
         DBUS_SYSTEM_BUS_ADDRESS=f"unix:path={runtime}/no-system-bus",LIBGL_ALWAYS_SOFTWARE="1",LP_NUM_THREADS="1",
         __EGL_VENDOR_LIBRARY_FILENAMES="/usr/share/glvnd/egl_vendor.d/50_mesa.json")
for key in ("DISPLAY","WAYLAND_DISPLAY","WAYLAND_SOCKET"):env.pop(key,None)
procs=[]
def launch(command,env,**kw):
    p=subprocess.Popen(command,env=env,**kw);procs.append(p);return p
def wait(predicate,timeout=8):
    deadline=time.monotonic()+timeout
    while time.monotonic()<deadline:
        v=predicate()
        if v:return v
        time.sleep(.03)
    raise AssertionError("timeout")
def lines(proc):
    q=queue.Queue()
    def read():
        for line in proc.stdout:q.put(line.strip())
        q.put(None)
    threading.Thread(target=read,daemon=True).start();return q
def get(q,prefix,timeout=6):
    line=q.get(timeout=timeout)
    assert line and line.startswith(prefix),(prefix,line)
    return line
try:
    we=dict(env)
    if prefix:we.update(LD_LIBRARY_PATH=f"{base}/lib:{base}/lib/weston",WESTON_MODULE_MAP=f"headless-backend.so={backend};pixman-renderer.so={modules}/pixman-renderer.so;kiosk-shell.so={base}/lib/weston/kiosk-shell.so")
    weston=launch([weston_bin,"--backend=headless","--renderer=pixman","--shell=kiosk","--socket=primary-parent","--width=1280","--height=720","--no-config","--idle-time=0",f"--log={root}/weston.log"],we,stdout=open(root/"weston-start.log","w"),stderr=subprocess.STDOUT)
    wait(lambda:(runtime/"primary-parent").is_socket())
    wm=launch([binary],dict(env,WAYLAND_DISPLAY="primary-parent"),stdout=open(root/"wm.log","w"),stderr=subprocess.STDOUT)
    def ready():
        m=re.search(r"mywm nested socket: ([^\s]+)",(root/"wm.log").read_text(errors="replace"))
        return m.group(1) if m and (runtime/f"mywm-{m.group(1)}.ctl").is_socket() else None
    display=wait(ready,12);clientenv=dict(env,WAYLAND_DISPLAY=display);ctl=runtime/f"mywm-{display}.ctl"
    def ipc(action,**args):
        with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as s:
            s.settimeout(3);s.connect(str(ctl));s.sendall(json.dumps(dict(action=action,**args)).encode()+b"\n")
            result=json.loads(s.makefile().readline())
        assert result["ok"],result
        return result["result"]
    def windows():return {w["id"]:w for w in ipc("windows")}
    def newwin(old):return wait(lambda:next(iter(set(windows())-set(old)),None))
    def click(id,button):
        ipc("focus",id=id)
        w=wait(lambda:(v if (v:=windows()[id])["focused"] else None));x,y,width,height=w["rect"]
        ipc("pointer",x=x+width//2,y=y+height//2)
        ipc("button",code=button,pressed=True);ipc("button",code=button,pressed=False)
        time.sleep(.25)
    def stop(p):
        p.terminate();p.wait(timeout=3)
    # Actual Qt zprimary advertised and independent actual middle-click paste.
    qt_env=dict(clientenv,QT_QPA_PLATFORM="wayland")
    sender=launch([root/"qt-client","sender"],qt_env,stdout=subprocess.PIPE,stderr=open(root/"qt.err","a"),text=True,bufsize=1)
    qs=lines(sender);sid=newwin(set());click(sid,272);get(qs,"QT_SEEDED")
    receiver=launch([root/"qt-client","receiver"],qt_env,stdout=subprocess.PIPE,stderr=open(root/"qt.err","a"),text=True,bufsize=1)
    qr=lines(receiver);rid=newwin({sid});click(rid,274)
    assert get(qr,"QT_PASTED")=="QT_PASTED 1 qt-primary qt-standard"
    print("QT_PRIMARY_MIDDLE_CLICK_PASS separate primary/standard",flush=True)
    stop(receiver);stop(sender);wait(lambda:not windows())
    def client(old):
        p=launch([root/"client"],clientenv,stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=open(root/"raw.err","a"),text=True,bufsize=1)
        q=lines(p);get(q,"READY");cmd(p,q,"make");return p,q,newwin(old)
    def cmd(p,q,action):
        p.stdin.write(action+"\n");p.stdin.flush()
        line=get(q,"DONE "+action.split()[0])
        if action.startswith("read"):return line.split(" ",2)[2]
        vals=list(map(int,line.split()[2:]));return dict(zip(["focus","p","c","pnull","cnull","psend","csend","pcancel","ccancel"],vals))
    a,qa,aid=client({});ipc("focus",id=aid);wait(lambda:cmd(a,qa,"status")["focus"])
    cmd(a,qa,"bindp");cmd(a,qa,"setc standard-A");cmd(a,qa,"setp primary-A")
    b,qb,bid=client({aid});ipc("focus",id=bid);wait(lambda:cmd(b,qb,"status")["focus"])
    # Device binds once already focused, must immediately receive selection.
    assert cmd(b,qb,"bindp")["p"]
    assert cmd(b,qb,"readp")=="primary-A" and cmd(b,qb,"readc")=="standard-A"
    cmd(b,qb,"save");initial=cmd(b,qb,"status")
    ipc("focus",id=aid);lost=wait(lambda:(v if not (v:=cmd(b,qb,"status"))["focus"] else None))
    assert not lost["p"] and lost["pnull"]>initial["pnull"],(initial,lost)
    sent=cmd(a,qa,"status")["psend"]
    assert cmd(b,qb,"read-stale")=="-" and cmd(a,qa,"status")["psend"]==sent
    # A nonfocused client cannot replace primary state.
    cmd(b,qb,"setp background-attempt")
    ipc("focus",id=bid);wait(lambda:cmd(b,qb,"status")["focus"])
    assert cmd(b,qb,"readp")=="primary-A"
    sent=cmd(a,qa,"status")["psend"]
    assert cmd(b,qb,"read-stale")=="-" and cmd(a,qa,"status")["psend"]==sent
    print("RAW_PRIMARY_FOCUS_PASS late bind, null on leave, stale read denied on loss and ABA, nonfocus write denied",flush=True)
    # Destroying live source while peer remains focused sends NULL now.
    initial=cmd(b,qb,"status");cmd(a,qa,"destroy-p")
    dead=wait(lambda:(v if not (v:=cmd(b,qb,"status"))["p"] else None))
    assert dead["focus"] and dead["pnull"]>initial["pnull"] and cmd(b,qb,"readc")=="standard-A"
    assert cmd(b,qb,"read-stale")=="-"
    cmd(b,qb,"drop-saved");cmd(b,qb,"destroy-p") # rejected background source
    print("RAW_PRIMARY_DESTROY_PASS focused peer revoked; independent clipboard retained",flush=True)
    # Same focused client replaces its selection. Retain the previous offer
    # maliciously; the compositor must reject it even without a focus change.
    cmd(b,qb,"setp epoch-one")
    assert cmd(b,qb,"readp")=="epoch-one";cmd(b,qb,"save")
    cmd(b,qb,"setp epoch-two")
    assert cmd(b,qb,"readp")=="epoch-two"
    sent=cmd(b,qb,"status")["psend"]
    assert cmd(b,qb,"read-stale")=="-" and cmd(b,qb,"status")["psend"]==sent
    cmd(b,qb,"drop-saved")
    print("RAW_PRIMARY_REPLACEMENT_PASS stale offer denied in same focus",flush=True)
    # New primary ownership + lock. Private compositor lock is final; no PAM
    # or host session involvement. Keep an adversarial old offer outstanding.
    ipc("focus",id=aid);wait(lambda:cmd(a,qa,"status")["focus"]);cmd(a,qa,"setp lock-primary")
    ipc("focus",id=bid);wait(lambda:cmd(b,qb,"status")["focus"])
    assert cmd(b,qb,"readp")=="lock-primary";cmd(b,qb,"save")
    initial=cmd(b,qb,"status");ipc("lock")
    wait(lambda:ipc("status")["locked"])
    locked=wait(lambda:(v if not (v:=cmd(b,qb,"status"))["focus"] else None))
    assert not locked["p"] and locked["pnull"]>initial["pnull"],(initial,locked)
    sent=cmd(a,qa,"status")["psend"]
    assert cmd(b,qb,"read-stale")=="-" and cmd(a,qa,"status")["psend"]==sent
    print("RAW_PRIMARY_LOCK_PASS no focus/offer transfer during lock",flush=True)
    print("PRIMARY_SELECTION_WAYLAND_PASS",flush=True)
finally:
    for p in reversed(procs):
        if p.poll() is None:p.terminate()
    for p in reversed(procs):
        try:p.wait(timeout=3)
        except subprocess.TimeoutExpired:p.kill();p.wait()
