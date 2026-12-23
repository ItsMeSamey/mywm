"""Private native Wayland primary selection, Qt middle click and stale-offer guard."""
import ctypes as C,json,os,pathlib,queue,re,select,shutil,socket,subprocess,sys,threading,time
binary,root=map(pathlib.Path,sys.argv[1:3]);runtime=root/"runtime";home=root/"home"
for p in (runtime,home,root/"config",root/"data",root/"cache",root/"state"):
    p.mkdir(mode=0o700,exist_ok=True)
private_xvfb=os.getenv("MYWM_TEST_XVFB")
prefix=os.getenv("MYWM_TEST_WESTON_PREFIX")
if private_xvfb:pass
elif prefix:
    base=pathlib.Path(prefix);backend=next((base/"lib").rglob("headless-backend.so"));modules=backend.parent
    weston_bin=base/"bin/weston"
else:
    weston_bin=shutil.which("weston");assert weston_bin
env=dict(os.environ,HOME=str(home),XDG_RUNTIME_DIR=str(runtime),XDG_CONFIG_HOME=str(root/"config"),
         XDG_DATA_HOME=str(root/"data"),XDG_CACHE_HOME=str(root/"cache"),XDG_STATE_HOME=str(root/"state"),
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
    if private_xvfb:
        # Separate X server with no device/audio access. XTest is used only
        # for the real parent keyboard event while MyWM IPC is locked.
        rd,wr=os.pipe()
        if os.getenv("MYWM_TEST_XVFB_LIBS"):we["LD_LIBRARY_PATH"]=os.environ["MYWM_TEST_XVFB_LIBS"]
        launch([private_xvfb,"-displayfd",str(wr),"-screen","0","1280x800x24","-nolisten","tcp","-noreset"],we,
               cwd=os.getenv("MYWM_TEST_XVFB_CWD"),pass_fds=(wr,),stdout=open(root/"xvfb.log","w"),stderr=subprocess.STDOUT)
        os.close(wr)
        try:
            assert select.select([rd],[],[],8)[0],"private Xvfb startup timeout"
            number=os.read(rd,64).decode().strip();assert number.isdigit()
        finally:os.close(rd)
        parent_display=":"+number
        outer=dict(env,DISPLAY=parent_display)
    else:
        if prefix:we.update(LD_LIBRARY_PATH=f"{base}/lib:{base}/lib/weston",WESTON_MODULE_MAP=f"headless-backend.so={backend};pixman-renderer.so={modules}/pixman-renderer.so;kiosk-shell.so={base}/lib/weston/kiosk-shell.so")
        weston=launch([weston_bin,"--backend=headless","--renderer=pixman","--shell=kiosk","--socket=primary-parent","--width=1280","--height=720","--no-config","--idle-time=0",f"--log={root}/weston.log"],we,stdout=open(root/"weston-start.log","w"),stderr=subprocess.STDOUT)
        wait(lambda:(runtime/"primary-parent").is_socket())
        outer=dict(env,WAYLAND_DISPLAY="primary-parent")
    wm=launch([binary],outer,stdout=open(root/"wm.log","w"),stderr=subprocess.STDOUT)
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
    def client(old,late=False):
        p=launch([root/"client"],dict(clientenv,MYWM_PRIVATE_LOCK_FIXTURE="1"),stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=open(root/"raw.err","a"),text=True,bufsize=1)
        q=lines(p);get(q,"READY");cmd(p,q,"make-latec" if late else "make");return p,q,newwin(old)
    def cmd(p,q,action):
        p.stdin.write(action+"\n");p.stdin.flush()
        line=get(q,"DONE "+action.split()[0])
        if action.startswith("read"):return line.split(" ",2)[2]
        vals=list(map(int,line.split()[2:]));return dict(zip(["focus","p","c","pnull","cnull","psend","csend","pcancel","ccancel"],vals))
    # Real text-copy path in a disposable compositor history, not the user's.
    # The same two LF bytes must reuse the durable blob and move to MRU.
    a,qa,aid=client({});ipc("focus",id=aid);wait(lambda:cmd(a,qa,"status")["focus"])
    history=root/"state/mywm/clipboard-blobs";index=history/"index.json"
    def rows():
        try:
            data=json.loads(index.read_text())
            return [(id,(history/f"{id}.blob").read_bytes()) for id,kind in data["history"] if not kind]
        except (OSError,ValueError,KeyError,TypeError):return []
    cmd(a,qa,"setc-double-lf")
    first=wait(lambda:next((id for id,value in rows() if value==b"\n\n"),None))
    cmd(a,qa,"setc fixture-other")
    wait(lambda:rows() and rows()[0][1]==b"fixture-other")
    original=(history/f"{first}.blob").stat()
    cmd(a,qa,"setc-double-lf")
    wait(lambda:rows() and rows()[0]==(first,b"\n\n"))
    assert sum(value==b"\n\n" for _,value in rows())==1
    stable=index.stat();sent=cmd(a,qa,"status")["csend"]
    cmd(a,qa,"setc-double-lf")
    wait(lambda:cmd(a,qa,"status")["csend"]>sent)
    time.sleep(.25)
    after=index.stat();stored=(history/f"{first}.blob").stat()
    assert (stable.st_ino,stable.st_mtime_ns)==(after.st_ino,after.st_mtime_ns)
    assert (original.st_ino,original.st_mtime_ns)==(stored.st_ino,stored.st_mtime_ns)
    assert rows()[0]==(first,b"\n\n") and sum(value==b"\n\n" for _,value in rows())==1
    print("REAL_CLIPBOARD_DUPLICATE_MRU_PASS exact two LF bytes, same durable ID, no duplicate/no-op rewrite",flush=True)
    stop(a);wait(lambda:not windows())
    # Core selection raw custom MIME bypasses MyWM's intentional
    # text/image history capture; the provider remains a live client.
    a,qa,aid=client({});ipc("focus",id=aid);wait(lambda:cmd(a,qa,"status")["focus"])
    cmd(a,qa,"setc-raw core-A")
    b,qb,bid=client({aid},late=True);ipc("focus",id=bid);wait(lambda:cmd(b,qb,"status")["focus"])
    assert cmd(b,qb,"bindc")["c"] and cmd(b,qb,"readc-raw")=="core-A"
    cmd(b,qb,"save-c")
    ipc("focus",id=aid);wait(lambda: not cmd(b,qb,"status")["focus"])
    sent=cmd(a,qa,"status")["csend"]
    assert cmd(b,qb,"read-stale-c")=="-" and cmd(a,qa,"status")["csend"]==sent
    cmd(b,qb,"setc-raw background-attempt")
    ipc("focus",id=bid);wait(lambda:cmd(b,qb,"status")["focus"])
    assert cmd(b,qb,"readc-raw")=="core-A"
    sent=cmd(a,qa,"status")["csend"]
    assert cmd(b,qb,"read-stale-c")=="-" and cmd(a,qa,"status")["csend"]==sent
    cmd(b,qb,"drop-saved-c")
    print("RAW_CORE_FOCUS_PASS late bind, focus loss/ABA, background write denied",flush=True)
    # Same focus replacement and NULL invalidate a still-live source.
    cmd(b,qb,"setc-raw one");assert cmd(b,qb,"readc-raw")=="one";cmd(b,qb,"save-c")
    cmd(b,qb,"setc-raw two");assert cmd(b,qb,"readc-raw")=="two"
    sent=cmd(b,qb,"status")["csend"];assert cmd(b,qb,"read-stale-c")=="-" and cmd(b,qb,"status")["csend"]==sent
    cmd(b,qb,"drop-saved-c");cmd(b,qb,"save-c");cmd(b,qb,"clear-c")
    assert not cmd(b,qb,"status")["c"]
    sent=cmd(b,qb,"status")["csend"];assert cmd(b,qb,"read-stale-c")=="-" and cmd(b,qb,"status")["csend"]==sent
    cmd(b,qb,"drop-saved-c")
    print("RAW_CORE_REPLACE_CLEAR_PASS same focus, live source no disclosure",flush=True)
    ipc("focus",id=aid);wait(lambda:cmd(a,qa,"status")["focus"]);cmd(a,qa,"setc-raw dead-source")
    ipc("focus",id=bid);wait(lambda:cmd(b,qb,"status")["focus"]);assert cmd(b,qb,"readc-raw")=="dead-source";cmd(b,qb,"save-c")
    old=cmd(b,qb,"status");cmd(a,qa,"destroy-c")
    dead=wait(lambda:(v if not (v:=cmd(b,qb,"status"))["c"] else None))
    assert dead["focus"] and dead["cnull"]>old["cnull"] and cmd(b,qb,"read-stale-c")=="-"
    cmd(b,qb,"drop-saved-c")
    print("RAW_CORE_DESTROY_PASS focused peer revoked immediately",flush=True)
    # The same client keeps keyboard focus through its actual accepted lock
    # surface, but clipboard focus is deliberately suppressed. A new
    # source/NULL request must not mutate the desktop clipboard.
    ipc("focus",id=aid);wait(lambda:cmd(a,qa,"status")["focus"]);cmd(a,qa,"setc-raw before-lock")
    ipc("focus",id=bid);wait(lambda:cmd(b,qb,"status")["focus"])
    assert cmd(b,qb,"readc-raw")=="before-lock";cmd(b,qb,"save-c")
    cmd(b,qb,"take-lock")
    def lock_state():
        b.stdin.write("lock-status\n");b.stdin.flush()
        return get(qb,"DONE lock-status").split()[2:]
    wait(lambda:lock_state()[:2]==["1","1"]);assert ipc("status")["locked"]
    if private_xvfb:
        # The parent is the newly-created, isolated X server. Focus its
        # sole visible application and send a harmless synthetic F12.
        x=C.CDLL("libX11.so.6");xt=C.CDLL("libXtst.so.6")
        V=C.c_void_p;U=C.c_ulong;I=C.c_int;PP=C.POINTER
        def bind(lib,name,result,args):
            f=getattr(lib,name);f.restype=result;f.argtypes=args;return f
        xd=bind(x,"XOpenDisplay",V,[C.c_char_p])(parent_display.encode());assert xd
        try:
            xr=bind(x,"XDefaultRootWindow",U,[V])(xd)
            rr=U();parent=U();children=PP(U)();n=C.c_uint()
            assert bind(x,"XQueryTree",I,[V,U,PP(U),PP(U),PP(PP(U)),PP(C.c_uint)])(xd,xr,C.byref(rr),C.byref(parent),C.byref(children),C.byref(n))
            try:
                # Choose the largest mapped top-level; the private server
                # contains only the candidate compositor's windows.
                areas=[]
                geom=bind(x,"XGetGeometry",I,[V,U,PP(U),PP(I),PP(I),PP(C.c_uint),PP(C.c_uint),PP(C.c_uint),PP(C.c_uint)])
                for win in list(children[:n.value]):
                    px=I();py=I();w=C.c_uint();h=C.c_uint();border=C.c_uint();depth=C.c_uint()
                    if geom(xd,win,C.byref(rr),C.byref(px),C.byref(py),C.byref(w),C.byref(h),C.byref(border),C.byref(depth)):
                        areas.append((w.value*h.value,win))
                area,win=max(areas);assert area>=1280*600
            finally:bind(x,"XFree",I,[V])(children)
            bind(x,"XSetInputFocus",I,[V,U,I,U])(xd,win,1,0)
            bind(x,"XRaiseWindow",I,[V,U])(xd,win)
            sync=bind(x,"XSync",I,[V,I]);sync(xd,0)
            ks=bind(x,"XStringToKeysym",U,[C.c_char_p])(b"F12")
            code=bind(x,"XKeysymToKeycode",C.c_ubyte,[V,U])(xd,ks);assert code
            key=bind(xt,"XTestFakeKeyEvent",I,[V,C.c_uint,I,U])
            key(xd,code,1,0);key(xd,code,0,0);sync(xd,0)
            wait(lambda:lock_state()==["1","1","1"])
        finally:bind(x,"XCloseDisplay",I,[V])(xd)
        print("RAW_CORE_LOCK_KEYBOARD_FOCUS_PASS actual private lock-surface keyboard focus",flush=True)
    sent=cmd(a,qa,"status")["csend"]
    assert cmd(b,qb,"read-stale-c")=="-" and cmd(a,qa,"status")["csend"]==sent
    cmd(b,qb,"setc-raw locked-write");cmd(b,qb,"clear-c")
    assert cmd(b,qb,"read-stale-c")=="-" and cmd(a,qa,"status")["csend"]==sent
    cmd(b,qb,"drop-lock");wait(lambda:not ipc("status")["locked"])
    ipc("focus",id=bid);wait(lambda:cmd(b,qb,"status")["focus"])
    assert cmd(b,qb,"readc-raw")=="before-lock"
    sent=cmd(a,qa,"status")["csend"]
    assert cmd(b,qb,"read-stale-c")=="-" and cmd(a,qa,"status")["csend"]==sent
    cmd(b,qb,"drop-saved-c")
    print("RAW_CORE_LOCK_PASS external lock cannot read or change desktop clipboard; unlock restores source (keyboard focus verified=%d)" % bool(private_xvfb),flush=True)
    stop(b);stop(a);wait(lambda:not windows())
    # Existing independent primary protocol regressions remain unchanged.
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
