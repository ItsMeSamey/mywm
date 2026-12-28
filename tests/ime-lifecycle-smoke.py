"""Private raw Wayland IME lifecycle: only synthetic endpoints, no host input or provider."""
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
    supervised=os.getenv("MYWM_TEST_IME_RESTART")=="1"
    if supervised:
        outer.pop("MYWM_PRIVATE_IME_SERVER_FD",None)
        outer["MYWM_IME_EXEC"]="/usr/lib/mywm/mykb/mykb-ime"
        wm=launch([binary],outer,stdout=open(root/"wm.log","w"),stderr=subprocess.STDOUT)
    else:
        server,provider_socket=socket.socketpair()
        outer.pop("MYWM_IME_EXEC",None)
        outer.update(MYWM_PRIVATE_IME_FIXTURE="1",MYWM_PRIVATE_IME_SERVER_FD=str(server.fileno()))
        wm=launch([binary,"--test-ime-private"],outer,pass_fds=(server.fileno(),),stdout=open(root/"wm.log","w"),stderr=subprocess.STDOUT)
        server.close()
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
    def cmd(client,command):
        p,q,kind=client
        p.stdin.write(command+"\n");p.stdin.flush()
        return list(map(int,get(q,kind).split()[1:]))
    def raw(kind):
        args=[root/"client"]
        raw_env=dict(env,MYWM_PRIVATE_IME_FIXTURE="1")
        if kind=="METHOD":
            args.append("method");raw_env["WAYLAND_SOCKET"]=str(provider_socket.fileno());fds=(provider_socket.fileno(),)
        else:raw_env["WAYLAND_DISPLAY"]=display;fds=()
        p=launch(args,raw_env,pass_fds=fds,stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=open(root/"raw.err","a"),text=True,bufsize=1)
        q=lines(p);get(q,"READY");return p,q,kind
    def editor():
        old=windows();a=raw("EDITOR");cmd(a,"make");return a,newwin(old)
    def focus(client,id):
        ipc("focus",id=id);wait(lambda:windows()[id]["focused"])
        return cmd(client,"round")
    if supervised:
        import signal
        def provider(previous=None):
            assert wm.poll() is None
            children=pathlib.Path(f"/proc/{wm.pid}/task/{wm.pid}/children")
            pids=[int(pid) for pid in children.read_text().split()
                  if pathlib.Path(f"/proc/{pid}/comm").read_text().strip()=="mykb-ime"]
            assert len(pids)<=1,pids
            return pids[0] if pids and pids[0]!=previous else None
        current=wait(provider)
        time.sleep(.5)
        client,window=editor()
        focus(client,window)
        for n,mode in enumerate(("initial","crash","manual","stuck")):
            if n:
                count=cmd(client,"round")[0]
                if mode=="crash":
                    os.kill(current,signal.SIGKILL)
                else:
                    if mode=="stuck":os.kill(current,signal.SIGSTOP)
                    subprocess.run([binary,"cli","restart-keyboard"],env=clientenv,check=True)
                current=wait(lambda:provider(current))
                wait(lambda:cmd(client,"round")[0]>count)
                time.sleep(.45)
            assert provider()==current and windows()[window]["focused"]
            before=cmd(client,"enable 0")
            time.sleep(.15)
            for down in (True,False):ipc("key",code=15,pressed=down)
            time.sleep(.15)
            after=cmd(client,"round")
            assert after[3]==n+1 and after[14]==before[14],(mode,before,after)
            print("IME_RESTART_PASS",mode,wm.pid,current,flush=True)
        sys.exit(0)
    m=raw("METHOD");provider_socket.close()
    a,aid=editor();a0=focus(a,aid);assert a0[0]>=1,a0
    a1=cmd(a,"late");assert a1[0]==a0[0] and a1[7]==1,a1
    cmd(a,"enable 0");m0=cmd(m,"round");assert m0[0]>=1 and m0[3]==0,m0
    dup=cmd(m,"duplicate");assert dup[4]==1 and dup[5]==0 and dup[3]==0,dup
    cmd(m,"destroy-duplicate");cmd(a,"bad 0");m1=cmd(m,"round");assert m1[3]==0,m1
    before=cmd(a,"round");serial=m1[2];cmd(m,"stage");assert cmd(a,"round")[2:6]==before[2:6]
    cmd(m,f"commit {serial}");after=cmd(a,"round");assert after[2:6]==[v+1 for v in before[2:6]],(before,after)
    assert after[9:13]==before[9:13],"inactive second editor received edit"
    print("IME_ATOMIC_LATE_DUPLICATE_PASS malformed inputs survived; edit sent once to enabled object",flush=True)
    # Wrong serial from old state, no edit even if pending operations supplied.
    cmd(m,"stage");stale=cmd(m,"round")[2];cmd(a,"enable 0");current=cmd(m,"round")[2];assert current!=stale
    before=cmd(a,"round");cmd(m,f"commit {stale}");assert cmd(a,"round")[2:6]==before[2:6]
    # Hardware press exactly once, forged and replay denied. Release the
    # actual queued press before issuing its real release to preserve order.
    cmd(m,"grab");before=cmd(a,"round")[14];g0=cmd(m,"round")[7]
    ipc("key",code=30,pressed=True);wait(lambda:cmd(m,"round")[7]>g0)
    assert cmd(a,"round")[14]==before,"grabbed key delivered before forwarding"
    cmd(m,"forge");assert cmd(a,"round")[14]==before
    cmd(m,"forward");assert cmd(a,"round")[14]==before+1
    cmd(m,"forward");assert cmd(a,"round")[14]==before+1
    g0=cmd(m,"round")[7];ipc("key",code=30,pressed=False);wait(lambda:cmd(m,"round")[7]>g0);cmd(m,"forward");assert cmd(a,"round")[14]==before+2
    cmd(m,"popup");rect=cmd(m,"round");assert rect[8]>=1 and rect[9:13]==[12,12,4,16],rect
    # The launcher drawer owns input while wl_keyboard focus deliberately
    # remains on the editor. Pending composition and the real grab must be
    # invalidated, not merely hidden. Super+A is the compositor drawer toggle.
    cmd(m,"stage");old=cmd(m,"round");editor0=cmd(a,"round")
    def drawer_toggle():
        for code,down in ((125,True),(30,True),(30,False),(125,False)):
            ipc("key",code=code,pressed=down)
    drawer_toggle()
    wait(lambda:cmd(m,"round")[1]>old[1]);wait(lambda:cmd(a,"round")[1]>editor0[1])
    assert windows()[aid]["focused"],"drawer unexpectedly changed actual core focus"
    blocked=cmd(a,"round");cmd(m,f"commit {old[2]}");cmd(m,"stage");cmd(m,f"commit {cmd(m,'round')[2]}");cmd(m,"forward")
    denied=cmd(a,"round");assert denied[2:6]==blocked[2:6] and denied[14]==blocked[14],(blocked,denied)
    drawer_toggle();wait(lambda:cmd(a,"round")[0]>blocked[0]);cmd(m,"release")
    restored=cmd(m,"round");cmd(a,"enable 0");wait(lambda:cmd(m,"round")[0]>restored[0])
    before=cmd(a,"round");serial=cmd(m,"round")[2];cmd(m,"stage");cmd(m,f"commit {serial}")
    assert cmd(a,"round")[2:6]==[v+1 for v in before[2:6]],"new generation did not resume"
    cmd(m,"grab")
    print("IME_MODAL_OWNERSHIP_PASS drawer retained core focus, old/pending edits and replay denied, fresh enable resumed",flush=True)
    # Focus replacement revokes staged edits/grab generation. The old
    # provider object must not send text or replay the stale hardware tuple.
    cmd(m,"stage");stale=cmd(m,"round")[2];b,bid=editor();focus(b,bid);cmd(b,"enable-nocaret 0");new=cmd(m,"round");assert new[2]!=stale and new[1]>m0[1] and new[9:13]==[0,0,0,0],new
    aa=cmd(a,"round");bb=cmd(b,"round");cmd(m,f"commit {stale}");cmd(m,"forward")
    assert cmd(a,"round")[2:6]==aa[2:6] and cmd(b,"round")[2:6]==bb[2:6]
    assert cmd(b,"round")[14]==bb[14]
    cmd(m,"release");cmd(b,"late");old=cmd(m,"round")[1];cmd(b,"destroy 0");assert cmd(m,"round")[1]>old
    print("IME_HARDWARE_FOCUS_PASS private real grab exact-once, forged/replayed/stale denied, focus replacement and active destroy",flush=True)
finally:
    for p in reversed(procs):
        if p.poll() is None:p.terminate()
    for p in reversed(procs):
        try:p.wait(timeout=3)
        except subprocess.TimeoutExpired:p.kill();p.wait()
