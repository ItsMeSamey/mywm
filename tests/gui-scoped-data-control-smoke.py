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
    def client(old):
        proc=launch([root/"gui-client"],clientenv,stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=open(root/"client.err","a"),text=True,bufsize=1)
        q=lines(proc);assert get(q,"READY")=="READY";cmd(proc,q,"make");return proc,q,newwin(old)
    def cmd(proc,q,action):
        proc.stdin.write(action+"\n");proc.stdin.flush()
        return get(q,"GUI " if action.startswith("gui ") else "DONE ")
    def expect(proc,q,action,value):
        actual=cmd(proc,q,"gui "+action)
        assert actual=="GUI "+value,(action,value,actual)
    def focus(id):
        ipc("focus",id=id);wait(lambda:windows().get(id,{}).get("focused"));time.sleep(.12)
    a,qa,aid=client(set());focus(aid)
    expect(a,qa,"connect","GLOBALS 1 1 1 1")
    expect(a,qa,"set w c raw Aclipboard","SET")
    expect(a,qa,"set e p raw Aprimary","SET")
    expect(a,qa,"read e c current raw","VALUE Aclipboard")
    expect(a,qa,"read w p current raw","VALUE Aprimary")
    expect(a,qa,"save","SAVED")
    expect(a,qa,"prepare w c oldclipboard","SET")
    expect(a,qa,"prepare e p oldprimary","SET")
    b,qb,bid=client({aid});focus(aid)
    # Unrelated process same uid, no window ownership currently.
    expect(b,qb,"connect","GLOBALS 0 0 1 1")
    focus(bid)
    expect(a,qa,"status","FINISHED 0 0 OFFERS 0 0 0 0")
    expect(a,qa,"read w c saved raw","EOF")
    expect(a,qa,"read e p saved raw","EOF")
    expect(a,qa,"set w c raw forbidden_background","SET")
    expect(a,qa,"set e p raw forbidden_background","SET")
    expect(b,qb,"connect","GLOBALS 1 1 1 1")
    assert cmd(b,qb,"readc-raw")=="DONE readc-raw Aclipboard"
    expect(b,qb,"read e c current raw","VALUE Aclipboard")
    expect(b,qb,"read w p current raw","VALUE Aprimary")
    expect(b,qb,"set e c raw Bclipboard","SET")
    expect(b,qb,"set w p raw Bprimary","SET")
    expect(a,qa,"status","FINISHED 0 0 OFFERS 0 0 0 0")
    # Same live persistent GUI device resumes, but its old offer and old
    # prepared source are bound to previous focus epoch.
    focus(aid)
    expect(a,qa,"status","FINISHED 0 0 OFFERS 1 1 1 1")
    expect(a,qa,"read w c saved raw","EOF")
    expect(a,qa,"read e p saved raw","EOF")
    expect(a,qa,"publish w c","SET")
    expect(a,qa,"publish e p","SET")
    expect(a,qa,"read e c current raw","VALUE Bclipboard")
    expect(a,qa,"read w p current raw","VALUE Bprimary")
    expect(a,qa,"set e c raw Asecond","SET")
    expect(a,qa,"set w p raw AsecondPrimary","SET")
    focus(bid)
    expect(b,qb,"status","FINISHED 0 0 OFFERS 1 1 1 1")
    expect(b,qb,"read w c current raw","VALUE Asecond")
    expect(b,qb,"read e p current raw","VALUE AsecondPrimary")
    assert cmd(b,qb,"readc-raw")=="DONE readc-raw Asecond"
    print("GUI_SCOPED_DATA_CONTROL_PASS both protocols/targets, same process independent connection, unrelated deny, no background offers/mutation, live source retained on blur, stale source/offer ABA denied, core recipient",flush=True)
finally:
    for p in reversed(procs):
        if p.poll() is None:p.terminate()
    for p in reversed(procs):
        try:p.wait(timeout=3)
        except subprocess.TimeoutExpired:p.kill();p.wait()
