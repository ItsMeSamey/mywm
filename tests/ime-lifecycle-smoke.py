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
    keyboard_repeat=os.getenv("MYWM_TEST_KEYBOARD_REPEAT")
    independent_queue=os.getenv("MYWM_TEST_KEYBOARD_QUEUE")=="1"
    parent_loss=keyboard_repeat=="parent-loss"
    render_latency=parent_loss or keyboard_repeat in ("latency","focus-latency")
    if parent_loss:
        assert private_xvfb and os.readlink("/proc/self/ns/net")!=os.environ["MYWM_TEST_PARENT_NET_NS"]
    release_latency=keyboard_repeat=="delivery" or (render_latency and os.getenv("MYWM_TEST_RELEASE_LATENCY")=="1")
    if keyboard_repeat=="dual-qt" or parent_loss:
        focus_config=os.environ["MYWM_TEST_FOCUS_CONFIG"]
        assert focus_config in ("0","1")
        config=root/"config"/"mywm"
        config.mkdir(mode=0o700)
        (config/"focus.conf").write_text(f"retain_workspace_focus = {'true' if focus_config=='1' else 'false'}\n")
    we=dict(env)
    if private_xvfb:
        # Separate X server with no device/audio access. XTest is used only
        # for synthetic edges in this newly created parent.
        rd,wr=os.pipe()
        if os.getenv("MYWM_TEST_XVFB_LIBS"):we["LD_LIBRARY_PATH"]=os.environ["MYWM_TEST_XVFB_LIBS"]
        launch([private_xvfb,"-displayfd",str(wr),"-screen","0","1280x800x24","-nolisten","tcp","-noreset"],we,
               cwd=os.getenv("MYWM_TEST_XVFB_CWD"),pass_fds=(wr,),stdout=open(root/"xvfb.log","w"),stderr=subprocess.STDOUT)
        os.close(wr)
        try:
            assert select.select([rd],[],[],8)[0],"private Xvfb startup timeout"
            # Xvfb may write the number and newline separately.
            with os.fdopen(rd, "rb", closefd=False) as announcement:
                number=announcement.readline(64).decode().strip()
            assert number.isdigit()
        finally:os.close(rd)
        parent_display=":"+number
        outer=dict(env,DISPLAY=parent_display)
    else:
        if prefix:we.update(LD_LIBRARY_PATH=f"{base}/lib:{base}/lib/weston",WESTON_MODULE_MAP=f"headless-backend.so={backend};pixman-renderer.so={modules}/pixman-renderer.so;kiosk-shell.so={base}/lib/weston/kiosk-shell.so")
        weston=launch([weston_bin,"--backend=headless","--renderer=pixman","--shell=kiosk","--socket=primary-parent","--width=2560" if render_latency else "--width=1280","--height=1600" if render_latency else "--height=720","--no-config","--idle-time=0",f"--log={root}/weston.log"],we,stdout=open(root/"weston-start.log","w"),stderr=subprocess.STDOUT)
        wait(lambda:(runtime/"primary-parent").is_socket())
        outer=dict(env,WAYLAND_DISPLAY="primary-parent")
    supervised=os.getenv("MYWM_TEST_IME_RESTART")=="1"
    if supervised:
        outer.pop("MYWM_PRIVATE_IME_SERVER_FD",None)
        outer["MYWM_IME_EXEC"]="/usr/bin/mykb"
        # Prediction fixture uses only an explicitly supplied verified public
        # cache generation, not host user data or packaged model bundles.
        generation=pathlib.Path(os.environ["MYWM_TEST_MODEL_GENERATION"]).resolve(strict=True)
        assert generation.name=="keyboard-model-v1" and (generation/"catalog.json").is_file()
        private_generation=root/"data/mykb/keyboard-models/keyboard-model-v1"
        private_generation.parent.mkdir(parents=True,exist_ok=True)
        private_generation.symlink_to(generation,target_is_directory=True)
        wm=launch([binary],outer,stdout=open(root/"wm.log","w"),stderr=subprocess.STDOUT)
    elif keyboard_repeat=="denial" or release_latency:
        outer.pop("MYWM_IME_EXEC",None)
        outer.pop("MYWM_PRIVATE_IME_SERVER_FD",None)
        outer.pop("MYWM_PRIVATE_IME_FIXTURE",None)
        wm=launch([binary],outer,stdout=open(root/"wm.log","w"),stderr=subprocess.STDOUT)
    else:
        server,provider_socket=socket.socketpair()
        outer.pop("MYWM_IME_EXEC",None)
        outer.update(MYWM_PRIVATE_IME_FIXTURE="1",MYWM_PRIVATE_IME_SERVER_FD=str(server.fileno()))
        wm=launch([binary,"--test-ime-private",*(["--test-isolated-domains"] if keyboard_repeat=="domains" or os.getenv("MYWM_TEST_ISOLATED_DOMAINS")=="1" else [])],outer,pass_fds=(server.fileno(),),stdout=open(root/"wm.log","w"),stderr=subprocess.STDOUT)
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
        result=list(map(int,get(q,kind).split()[1:]))
        if keyboard_repeat in ("domains","grip","repeat-config") or os.getenv("MYWM_TEST_ISOLATED_DOMAINS")=="1":result.extend(map(int,get(q,"REPEAT").split()[1:]))
        if keyboard_repeat=="grip":result.extend(map(int,get(q,"GRIP").split()[1:]))
        return result
    def raw(kind):
        args=[root/"client"]
        raw_env=dict(env,MYWM_PRIVATE_IME_FIXTURE="1")
        if keyboard_repeat in ("domains","grip","repeat-config"):raw_env["MYWM_TEST_ISOLATED_DOMAINS"]="1"
        if keyboard_repeat=="grip":raw_env["MYWM_TEST_IME_GRIP"]="1"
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
            pids=[]
            for child in children.read_text().split():
                pid=int(child)
                try:
                    if (pathlib.Path(f"/proc/{pid}/exe").resolve(strict=True)==pathlib.Path("/usr/bin/mykb").resolve(strict=True)
                        and pathlib.Path(f"/proc/{pid}/cmdline").read_bytes().split(b"\0")[:-1]==[b"/usr/bin/mykb",b"ime"]):
                        pids.append(pid)
                except FileNotFoundError:pass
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
    if keyboard_repeat=="denial":
        for request in (
            dict(action="fixture-key",device=1,code=30,pressed=True),
            dict(action="fixture-keyboard-remove",device=1),
            dict(action="fixture-keyboard-pause"),
        ):
            with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as s:
                s.settimeout(3);s.connect(str(ctl));s.sendall(json.dumps(request).encode()+b"\n")
                result=json.loads(s.makefile().readline())
            assert result=={"ok":False,"error":"private keyboard fixture required"},result
        print("KEYBOARD_PRIVATE_ACTIONS_DENIED_NORMAL_SESSION",flush=True)
        sys.exit(0)
    # Release can run the same Qt load through public IPC without test hooks.
    if release_latency:
        assert not (runtime/f"mywm-{display}.stats").exists(),"expected release binary"
    else:
        m=raw("METHOD");provider_socket.close()
    def repeat_config(a,b):
        one,two,grab=(cmd(a,"round")[-3:],cmd(b,"round")[-3:],cmd(m,"round")[-3:])
        assert one[1:]==two[1:]==grab[1:]==[40,190],(one,two,grab)
        ipc("adjust_setting",index=7,delta=1)
        ipc("adjust_setting",index=8,delta=1)
        def wanted(client,prior):
            v=cmd(client,"round")[-3:]
            return v if v==[prior[0]+2,41,200] else None
        changed_one=wait(lambda:wanted(a,one))
        changed_two=wait(lambda:wanted(b,two))
        changed_grab=wait(lambda:wanted(m,grab))
        cmd(m,"release")
        ipc("adjust_setting",index=7,delta=-1)
        ipc("adjust_setting",index=8,delta=-1)
        assert cmd(a,"round")[-3:]==[changed_one[0]+2,40,190]
        assert cmd(b,"round")[-3:]==[changed_two[0]+2,40,190]
        # Revoked grab must not receive new repeat state.
        assert cmd(m,"round")[-3:]==changed_grab
        cmd(m,"grab")
        assert cmd(m,"round")[-3:]==[changed_grab[0]+1,40,190]
        print("REAL_ALL_SEAT_AND_CURRENT_IME_REPEAT_CONFIG_PASS",keyboard_repeat,flush=True)
    if keyboard_repeat=="repeat-config":
        a,aid=editor();focus(a,aid);cmd(a,"enable 0")
        b,bid=editor();focus(b,bid);cmd(b,"enable 0");cmd(m,"grab")
        repeat_config(a,b);cmd(m,"release");sys.exit(0)
    if keyboard_repeat=="grip":
        a,aid=editor();focus(a,aid);cmd(a,"enable 0")
        wait(lambda:cmd(m,"round")[0]>0)
        cmd(m,"popup")
        def pointer(x,y):
            ipc("pointer",x=x,y=y)
            return cmd(m,"round")[-7:]
        def button(dev,pressed):
            ipc("fixture-button",device=dev,code=272,pressed=pressed)
            return cmd(m,"round")[-7:]
        outputs=ipc("outputs");assert len(outputs)==1,outputs
        # The actual 100x42 floating provider is centered and 24px above
        # the bottom, not a caret-attached suggestion strip.
        ox,oy,w,h=outputs[0]["rect"]
        x=ox+(w-100)//2+10;y=oy+h-42-24+10
        first=wait(lambda:(v if (v:=pointer(x,y))[4] and v[-2:]==[10,10] else None))
        down=button(1,True);assert down[2]==first[2]+1,down
        moved=pointer(x+100,y-100);assert moved[4] and moved[-2:]==[10,10],moved
        # An additional same-code physical owner cannot end the primary
        # grip. Its release does not send a duplicate logical edge.
        button(2,True);secondary=button(2,False)
        assert secondary[3]==down[3],secondary
        moved=pointer(x+150,y-140);assert moved[-2:]==[10,10],moved
        up=button(1,False);assert up[3]==down[3]+1,up
        free=pointer(x+155,y-135);assert free[-2:]==[15,15] and free[4],free
        assert windows()[aid]["focused"],"grip stole editor keyboard focus"
        # Device retirement cancels its grip before another motion.
        assert button(1,True)[2]==down[2]+1
        ipc("fixture-pointer-remove",device=1);released=cmd(m,"round")[-7:]
        assert released[3]==up[3]+1,released
        moved=pointer(x+160,y-130);assert moved[-2:]==[20,20],moved
        print("IME_FLOATING_GRIP_REAL_POINTER_DEVICE_AND_EDITOR_FOCUS_PASS",flush=True)
        sys.exit(0)
    if keyboard_repeat=="domains":
        def fk(code,down,dev=1,ms=123456):
            ipc("fixture-key",device=dev,code=code,pressed=down,time_ms=ms)
        def super_s():
            for code,down in ((125,True),(31,True),(31,False),(125,False)):fk(code,down)
        a,aid=editor();a0=focus(a,aid);assert a0[22]>0 and a0[23:25]==[40,190],a0
        cmd(a,"enable 0");m0=cmd(m,"round");assert m0[0]>0 and m0[3]==0,m0
        cmd(m,"grab");cmd(m,"popup");old=cmd(m,"round");assert old[8]>0 and old[9:13]==[12,12,4,16],old
        assert old[16]>0 and old[17:19]==[40,190],old
        a0=cmd(a,"round");fk(30,True);p=cmd(m,"round");assert p[7]>old[7],(old,p)
        cmd(m,"forward");assert cmd(a,"round")[15:17]==[a0[15]+1,a0[16]]
        cmd(m,"stage");stale=cmd(m,"round")[2]
        super_s();wait(lambda:ipc("status")["bank"]=="special")
        hidden=cmd(a,"round");assert hidden[21]==a0[21] and hidden[1]>a0[1],(a0,hidden)
        fk(30,False);hidden=cmd(a,"round");assert hidden[15:17]==[a0[15]+1,a0[16]+1],hidden
        cmd(m,f"commit {stale}");assert cmd(a,"round")[2:6]==hidden[2:6]
        print("DOMAIN_RETAINED_CORE_PHYSICAL_UP_PASS",flush=True)
        b,bid=editor();b0=focus(b,bid);assert b0[22]>0 and b0[23:25]==[40,190],b0
        cmd(b,"enable 0");now=cmd(m,"round");assert now[0]>old[0] and now[3]==0 and now[2]!=stale,now
        assert now[9:13]==[12,12,4,16],now
        cmd(m,"commit "+str(stale));assert cmd(b,"round")[2:6]==b0[2:6]
        cmd(m,"release");cmd(m,"grab");repeat_config(a,b);b0=cmd(b,"round")
        fk(30,True);q=cmd(m,"round");assert q[14]!=p[14],(p,q)
        cmd(m,f"return-time {p[14]} 30 1");assert cmd(b,"round")[15:17]==b0[15:17]
        cmd(m,"forward");assert cmd(b,"round")[15:17]==[b0[15]+1,b0[16]]
        # Same logical key from two distinct physical devices must not
        # re-arm repeat; removing the last owner sends one real release.
        fk(30,True,2);assert cmd(m,"round")[7]==q[7]
        ipc("fixture-keyboard-remove",device=1);assert cmd(b,"round")[15:17]==[b0[15]+1,b0[16]]
        ipc("fixture-keyboard-remove",device=2);assert cmd(b,"round")[15:17]==[b0[15]+1,b0[16]+1]
        print("DOMAIN_IME_STALE_RECEIPT_AND_MULTI_DEVICE_UP_PASS",flush=True)
        cmd(m,"stage");serial=cmd(m,"round")[2];before=cmd(b,"round");cmd(m,f"commit {serial}")
        assert cmd(b,"round")[2:6]==[n+1 for n in before[2:6]]
        assert cmd(a,"round")[2:6]==hidden[2:6]
        cmd(m,"release")
        super_s();wait(lambda:ipc("status")["bank"]=="normal")
        back=cmd(a,"round");assert back[21]==hidden[21] and back[0]>hidden[0],back
        cmd(a,"enable 0");cmd(m,"grab");now=cmd(m,"round");assert now[0]>old[0] and now[3]==0,now
        cmd(m,"release");fk(30,True);before=cmd(a,"round");assert before[15]==hidden[15]+1,before
        b_before=cmd(b,"round");ipc("lock");wait(lambda:ipc("status")["locked"])
        locked=cmd(a,"round");b_locked=cmd(b,"round");assert locked[21]>before[21] and b_locked[21]>b_before[21],(locked,b_locked)
        fk(30,False);assert cmd(a,"round")[15:17]==locked[15:17]
        assert cmd(b,"round")[15:17]==b_locked[15:17]
        print("DOMAIN_TWO_BANK_LOCK_RELEASE_LOCAL_PASS",flush=True)
        sys.exit(0)
    if keyboard_repeat=="delivery":
        # No private IPC. Queue a real release or focus change while the
        # first client has paused dispatch and its repeat deadline passes.
        def probe(tag,gated):
            old=windows()
            env_qt=dict(clientenv,QT_QPA_PLATFORM="wayland")
            env_qt.pop("MYWM_QT_DELIVERY_GATE",None)
            if gated:env_qt["MYWM_QT_DELIVERY_GATE"]="1"
            path=root/(tag+".log")
            proc=launch([root/"qt-keys"],env_qt,stdin=subprocess.PIPE,
                        stdout=open(path,"w"),stderr=subprocess.STDOUT)
            return proc,newwin(old),path
        client,source,log=probe("source",True)
        def settled(path, expected):
            text=path.read_text()
            edges=re.findall(r"^OBSERVER (enter|leave) (\d+) ",text,re.M)
            if not edges or edges[-1][0]!=expected:return False
            if independent_queue:
                other=re.findall(r"^INDEPENDENT (enter|leave) (\d+) ",text,re.M)
                if other!=edges:return False
            return True
        # A peer can report enter while the original widget still has its
        # first enter outstanding. Complete both edges before taking offsets.
        wait(lambda:settled(log,"enter"))
        peer,target,peer_log=probe("peer",False)
        wait(lambda:settled(peer_log,"enter") and settled(log,"leave"))
        for i,edge in enumerate(("up","leave")*4):
            ipc("focus",id=source)
            wait(lambda:windows()[source]["focused"])
            wait(lambda:settled(log,"enter"))
            offset=log.stat().st_size
            def trace():
                assert client.poll() is None and peer.poll() is None
                return log.read_bytes()[offset:].decode()
            ipc("key",code=30,pressed=True)
            wait(lambda:"WAITING" in trace())
            if edge=="up":ipc("key",code=30,pressed=False)
            else:ipc("focus",id=target)
            ack=time.monotonic_ns()//1000
            time.sleep(.35)
            assert "OBSERVER "+edge not in trace(),trace()
            if independent_queue:
                # The main loop is still gated. Only Qt reads the socket.
                # The independent queue can dispatch what Qt already read.
                assert "INDEPENDENT "+edge+" " in trace(),trace()
            client.stdin.write(b"x");client.stdin.flush()
            wait(lambda:("A_UP 0" if edge=="up" else "FOCUS_OUT") in trace())
            if edge=="leave":ipc("key",code=30,pressed=False)
            time.sleep(.25)
            result=trace()
            edges=re.findall(r"^OBSERVER (\w+) \d+ (\d+)$",result,re.M)
            assert [name for name,_ in edges]==["down",edge],result
            assert int(edges[1][1])>=ack+350000,result
            assert result.count("A_DOWN 0")==1 and "A_DOWN 1" not in result,result
            assert result.count("A_UP 0")==int(edge=="up"),result
            if independent_queue:
                receipts=re.findall(r"^INDEPENDENT (down|up|leave) (\d+) (\d+)$",result,re.M)
                widgets=re.findall(r"^OBSERVER (down|up|leave) (\d+) (\d+)$",result,re.M)
                assert [x[:2] for x in receipts]==[x[:2] for x in widgets],result
                print("GATED_QUEUE",i,edge,"ack_to_queue_us",int(receipts[-1][2])-ack,
                      "queue_to_dispatch_us",int(widgets[-1][2])-int(receipts[-1][2]),flush=True)
            print("GATED_RELEASE_CLIENT_PASS",i,edge,flush=True)
        sys.exit(0)
    if parent_loss:
        assert private_xvfb and parent_display.startswith(":")
        x=C.CDLL("libX11.so.6");xt=C.CDLL("libXtst.so.6")
        V=C.c_void_p;U=C.c_ulong;I=C.c_int;PP=C.POINTER
        def bind(lib,name,result,args):
            f=getattr(lib,name);f.restype=result;f.argtypes=args;return f
        xd=bind(x,"XOpenDisplay",V,[C.c_char_p])(parent_display.encode());assert xd
        xr=bind(x,"XDefaultRootWindow",U,[V])(xd)
        rr=U();parent=U();children=PP(U)();n=C.c_uint()
        assert bind(x,"XQueryTree",I,[V,U,PP(U),PP(U),PP(PP(U)),PP(C.c_uint)])(xd,xr,C.byref(rr),C.byref(parent),C.byref(children),C.byref(n))
        try:
            # Choose the largest mapped top-level; the private server
            # contains only the candidate compositor's windows.
            areas=[]
            geom=bind(x,"XGetGeometry",I,[V,U,PP(U),PP(I),PP(I),PP(C.c_uint),PP(C.c_uint),PP(C.c_uint),PP(C.c_uint)])
            for win in children[:n.value]:
                px=I();py=I();w=C.c_uint();h=C.c_uint();border=C.c_uint();depth=C.c_uint()
                if geom(xd,win,C.byref(rr),C.byref(px),C.byref(py),C.byref(w),C.byref(h),C.byref(border),C.byref(depth)):
                    areas.append((w.value*h.value,win))
            area,win=max(areas);assert area>=1280*600
        finally:bind(x,"XFree",I,[V])(children)
        bind(x,"XSetInputFocus",I,[V,U,I,U])(xd,win,1,0)
        bind(x,"XRaiseWindow",I,[V,U])(xd,win)
        sync=bind(x,"XSync",I,[V,I]);sync(xd,0)
        ks=bind(x,"XStringToKeysym",U,[C.c_char_p])(b"a")
        code=bind(x,"XKeysymToKeycode",C.c_ubyte,[V,U])(xd,ks);assert code
        key=bind(xt,"XTestFakeKeyEvent",I,[V,C.c_uint,I,U])
        def send_x(down):
            assert key(xd,code,int(down),0)
            sync(xd,0)
    if render_latency:
        old=windows()
        qtenv=dict(clientenv,QT_QPA_PLATFORM="wayland")
        native_trace=os.getenv("MYWM_TEST_KEYBOARD_NATIVE")=="1"
        if native_trace:
            assert os.getenv("MYWM_TEST_KEYBOARD_OBSERVER")=="1" and not parent_loss
            qtenv.update(WAYLAND_DEBUG="client",MYWM_TEST_KEYBOARD_NATIVE="1")
        qt=launch([root/"qt-keys"],qtenv,stdout=subprocess.PIPE,stderr=open(root/"qt.err","w"),text=True,bufsize=1)
        q=lines(qt);id=newwin(old)
        n=3
        load=[]
        stop_load=threading.Event()
        renders=[]
        for k in range(n):
            old=windows()
            proc=launch([root/"render-load"],clientenv,stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=open(root/f"render-{k}.err","w"),text=True,bufsize=1)
            rq=lines(proc);get(rq,"READY")
            proc.stdin.write("make\n");proc.stdin.flush();get(rq,"DONE make",8)
            target=newwin(old);load.append((proc,rq))
        ipc("focus",id=id);wait(lambda:windows()[id]["focused"])
        loaded=set()
        def churn(proc,rq):
            count=0
            while not stop_load.is_set() and proc.poll() is None:
                try:
                    proc.stdin.write("replace\n");proc.stdin.flush()
                    get(rq,"DONE replace",6);count+=1
                    if parent_loss and count==2:loaded.add(proc.pid)
                except Exception as e:
                    print("LOAD_STOP",str(e),flush=True);break
            renders.append(count)
            print("RENDER_COMMITS",count,flush=True)
        workers=[threading.Thread(target=churn,args=x,daemon=True) for x in load]
        for th in workers:th.start()
        time.sleep(.3)
        if parent_loss:
            wait(lambda:len(loaded)==n,20)
            # Discard startup FocusOut when the load clients mapped.
            while not q.empty():assert q.get().startswith("FOCUS_OUT ")
            def expect_key(prefix):
                deadline=time.monotonic()+6
                while time.monotonic()<deadline:
                    row=q.get(timeout=6)
                    assert row,row
                    if row.startswith(prefix):return
                    assert row.startswith(("A_DOWN 1 ", "A_UP 1 ")),row
                raise AssertionError("missing "+prefix)
            send_x(True)
            expect_key("A_DOWN 0 ")
            expect_key("A_DOWN 1 ")
            # XSync confirms only parent server processing. The Qt client
            # must see an actual non-repeat release even when its parent
            # receives no physical up and the renderer is still busy.
            focus=bind(x,"XSetInputFocus",I,[V,U,I,U])
            focus(xd,0,1,0);sync(xd,0)
            send_x(False)
            expect_key("A_UP 0 ")
            stop_load.set()
            for worker in workers:worker.join(timeout=7)
            assert len(renders)==n and min(renders)>1,renders
            time.sleep(.5)
            assert q.empty() and qt.poll() is None,"repeat or duplicate after blur"
            # Close the load windows after the stop check, so parent
            # pointer re-entry cannot select a different application.
            for proc,_ in load:
                proc.stdin.write("quit\n");proc.stdin.flush()
                assert proc.wait(timeout=6)==0
            wait(lambda:set(windows())=={id})
            focus(xd,win,1,0);sync(xd,0)
            wait(lambda:windows()[id]["focused"])
            send_x(True)
            get(q,"A_DOWN 0 ")
            send_x(False)
            expect_key("A_UP 0 ")
            time.sleep(.5)
            assert q.empty() and qt.poll() is None
            print("LOADED_PARENT_FOCUS_LOSS_AND_REACQUIRE_PASS",focus_config,flush=True)
            sys.exit(0)
        started=time.monotonic()
        out=[]
        if keyboard_repeat=="focus-latency":
            for i in range(8):
                ipc("focus",id=id);wait(lambda:windows()[id]["focused"])
                time.sleep(.1)
                while not q.empty():q.get()
                ipc("key",code=30,pressed=True)
                while True:
                    row=q.get(timeout=6);assert row,row
                    bits=row.split()
                    if bits[:2]==["A_DOWN","0"]:break
                down=int(bits[2]);time.sleep(.15)
                send=time.monotonic_ns()//1000
                ipc("focus",id=target)
                ack=time.monotonic_ns()//1000
                repeats=[]
                while True:
                    row=q.get(timeout=6);assert row,row
                    bits=row.split()
                    if bits[0]=="FOCUS_OUT":leave=int(bits[1]);break
                    if bits[:2]==["A_DOWN","1"]:repeats.append(int(bits[2]))
                # Keep the synthetic key held until the old widget loses focus.
                ipc("key",code=30,pressed=False)
                out.append(dict(trial=i,down=down,focus_send=send,focus_ack=ack,leave=leave,
                    repeats_after_ack=sum(x>=ack for x in repeats),repeat_timestamps=repeats))
                print("FOCUS_TRIAL",json.dumps(out[-1]),flush=True)
        else:
            for i in range(14):
                while not q.empty():q.get()
                before=time.monotonic_ns()//1000
                ipc("key",code=30,pressed=True)
                downack=time.monotonic_ns()//1000
                while True:
                    row=q.get(timeout=6);assert row,row
                    bits=row.split()
                    if bits[:2]==["A_DOWN","0"]:break
                down=int(bits[2])
                # Synthetic hold shorter than 190ms negotiated repeat.
                time.sleep(0.15)
                upsend=time.monotonic_ns()//1000
                ipc("key",code=30,pressed=False)
                upack=time.monotonic_ns()//1000
                repeats=[]
                while True:
                    row=q.get(timeout=6);assert row,row
                    bits=row.split()
                    if bits[:2]==["A_UP","0"]:
                        up=int(bits[2]);break
                    if bits[:2]==["A_DOWN","1"]:repeats.append(int(bits[2]))
                out.append(dict(trial=i,down_send=before,down_ack=downack,down=down,up_send=upsend,up_ack=upack,up=up,
                    after_send=sum(x>=upsend for x in repeats),after_ack=sum(x>=upack for x in repeats),repeat_timestamps=repeats))
                print("TRIAL",json.dumps(out[-1]),flush=True)
                time.sleep(.05)

        stop_load.set()
        for th in workers:th.join(timeout=7)
        elapsed=time.monotonic()-started
        assert len(renders)==n and min(renders)>1,renders
        if keyboard_repeat=="focus-latency":
            repeats=sum(x["repeats_after_ack"] for x in out)
            lag=max(x["leave"]-x["focus_ack"] for x in out)/1000
        else:
            repeats=sum(x["after_ack"] for x in out)
            lag=max(x["up"]-x["up_ack"] for x in out)/1000
        event="focus" if keyboard_repeat=="focus-latency" else "up"
        post_dispatch=None
        if os.getenv("MYWM_TEST_KEYBOARD_OBSERVER")=="1":
            # Ignore startup focus transitions before the first A press.
            # The second binding must dispatch one matching stop per down.
            terminal="leave" if event=="focus" else "up"
            def receipts(prefix="OBSERVER"):
                rows=re.findall("^"+prefix+r" (\w+) (\d+) (\d+)$",(root/"qt.err").read_text(),re.M)
                first=next((i for i,row in enumerate(rows) if row[0]=="down"),len(rows))
                edges=[row for row in rows[first:] if row[0]!="enter"]
                return edges if len(edges)>=2*len(out) else None
            edges=wait(receipts)
            assert [e[0] for e in edges]==["down",terminal]*len(out),edges
            if independent_queue:
                independent=wait(lambda:receipts("INDEPENDENT"))
                assert [x[:2] for x in independent]==[x[:2] for x in edges],(independent,edges)
                for row,(_,serial,stamp),(_,_,main) in zip(out,independent[1::2],edges[1::2]):
                    stamp=int(stamp)
                    assert stamp>=row[event+"_send"],(stamp,row)
                    print("KEYBOARD_QUEUE",row["trial"],terminal,serial,stamp,
                          "ack_to_queue_us",stamp-row[event+"_ack"],
                          "queue_to_dispatch_us",int(main)-stamp,
                          "repeats_after_queue",sum(t>=stamp for t in row["repeat_timestamps"]),flush=True)
            if native_trace:
                # stderr records libwayland dispatch and widget delivery in
                # order. Do not compare its wrapping clock with monotonic_ns.
                trace=(root/"qt.err").read_text().splitlines()
                widgets={}
                timers=[]
                for i,line in enumerate(trace):
                    if line.startswith("CLIENT_TIMER "):
                        _,interval,stamp=line.split()
                        if interval in ("190","25"):
                            timers.append((i,int(stamp)))
                    if line.startswith("NATIVE "):
                        _,kind,stamp,proxy,auto,focused,keytime=line.split()
                        widgets[int(stamp)]=(i,kind,proxy,auto,focused,keytime)
                def wire(proxy,method,serial):
                    pattern=rf"\bwl_keyboard[#@]{proxy}\.{method}\({serial},"
                    hit=[i for i,line in enumerate(trace) if re.search(pattern,line)]
                    assert len(hit)==1,(proxy,method,serial,hit)
                    return hit[0]
                after_native=0
                for row,(_,start,_),(_,stop,_) in zip(out,edges[::2],edges[1::2]):
                    index,kind,proxy,auto,focused,keytime=widgets[row["down"]]
                    assert (kind,auto,focused)==("down","0","1") and proxy!="0"
                    begin=wire(proxy,"key",start)
                    end=wire(proxy,"leave" if event=="focus" else "key",stop)
                    assert begin<index and begin<end
                    # Distinguish Qt auto-repeat from a second wire press.
                    keys=[line for line in trace[begin:end]
                          if re.search(rf"\bwl_keyboard[#@]{proxy}\.key\(",line)]
                    assert len(keys)==1,keys
                    if event=="up":
                        up=widgets[row["up"]]
                        assert end<up[0] and up[1:4]==("up",proxy,"0")
                    for stamp in row["repeat_timestamps"]:
                        at,kind,owner,auto,focused,repeat_time=widgets[stamp]
                        assert (kind,owner,auto)==("down",proxy,"1")
                        after_native+=int(at>end)
                        if stamp>=row[event+"_ack"] or at>end:
                            # The controlled fixture negotiates 190 ms then 25 ms.
                            # Report the nearest matching timer without assuming
                            # that a timer interval alone proves its identity.
                            timer=next(((idx,t) for idx,t in reversed(timers)
                                        if index<idx<at),None)
                            print("QT_NATIVE_REPEAT",row["trial"],terminal,stop,
                                  "after_ack_us",stamp-row[event+"_ack"],
                                  "after_native_dispatch",int(at>end),
                                  "timer_to_widget_us",stamp-timer[1] if timer else None,
                                  "timer_before_terminal",int(timer[0]<end) if timer else None,
                                  "widget_focused",focused,
                                  "same_press_time",int(keytime==repeat_time),flush=True)
                print("QT_NATIVE_KEYBOARD",terminal,len(out),"post_native_repeats",after_native,flush=True)
            post_dispatch=0
            for row,(_,serial,stamp) in zip(out,edges[1::2]):
                stamp=int(stamp)
                assert stamp>=row[event+"_send"],(stamp,row)
                post_dispatch+=sum(t>=stamp for t in row["repeat_timestamps"])
                print("KEYBOARD_CLIENT_DISPATCH",row["trial"],terminal,serial,stamp,
                      "ack_to_dispatch_us",stamp-row[event+"_ack"],
                      "dispatch_to_widget_us",row[terminal]-stamp,flush=True)
            print("KEYBOARD_OBSERVER",terminal,"pairs",len(out),"post_dispatch_repeats",post_dispatch,flush=True)
        after_send=sum(t>=x[event+"_send"] for x in out for t in x["repeat_timestamps"])
        max_ack=max(x[event+"_ack"]-x[event+"_send"] for x in out)/1000
        print("KEYBOARD_RENDER_LATENCY",keyboard_repeat,"elapsed",elapsed,"max_queued_ms",lag,
              "post_ack_repeats",repeats,"post_send_repeats",after_send,"max_send_to_ack_ms",max_ack,flush=True)
        if native_trace:assert after_native==0,after_native
        if post_dispatch is not None:assert post_dispatch==0,post_dispatch
        assert repeats==0,(keyboard_repeat,repeats,lag)
        sys.exit(0)
    if keyboard_repeat=="external-lock":
        a,aid=editor();focus(a,aid)
        def fk(code,down):
            ipc("fixture-key",device=1,code=code,pressed=down)
        fk(42,True);assert cmd(a,"round")[19]!=0
        lock=launch([root/"lock"],dict(clientenv,MYWM_PRIVATE_LOCK_FIXTURE="1"),
            stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=open(root/"lock.err","w"),text=True,bufsize=1)
        lq=lines(lock);get(lq,"READY")
        def lc(action):
            lock.stdin.write(action+"\n");lock.stdin.flush()
            return list(map(int,get(lq,"DONE "+action).split()[2:]))
        lc("lock");wait(lambda:lc("status")[0]==1);lc("surface")
        fk(30,True);fk(30,False)
        shifted=lc("status");assert shifted[6]!=0 and shifted[8:]==[1,1],shifted
        fk(42,False);after=lc("status")
        print("LOCK_MODIFIER_RELEASE_RECEIPT",shifted[6:],after[6:],flush=True)
        # Lock never got a Shift down. It may receive a modifier mask update,
        # but must not receive orphan Shift key-up and must not keep Shift.
        assert after[6]==0 and after[7]==0,after
        fk(30,True);fk(30,False);fresh=lc("status")
        assert fresh[6]==0 and fresh[8:]==[2,2],fresh
        # Hold a real modifier on the lock's client stream while its valid
        # owner unlocks. Ordinary editor inherits the actual modifier mask,
        # but not a credential key press. Release through a new IME grab.
        fk(42,True);assert lc("status")[6]!=0
        lc("unlock");wait(lambda:not ipc("status")["locked"])
        before=cmd(a,"round");assert before[19]!=0,before
        # External unlock is asynchronous; reconcile the actual private
        # input owner before enabling its new text-input generation.
        ipc("pointer",x=5,y=5)
        activated=cmd(m,"round")[0]
        cmd(a,"enable 0")
        wait(lambda:cmd(m,"round")[0]>activated)
        cmd(m,"grab")
        g=cmd(m,"round")[7]
        fk(42,False);wait(lambda:cmd(m,"round")[7]>g)
        after=cmd(a,"round")
        assert after[19]==0 and after[18]==before[18],(before,after)
        cmd(m,"forward");assert cmd(a,"round")[18]==before[18]
        g=cmd(m,"round")[7]
        fk(30,True);wait(lambda:cmd(m,"round")[7]>g);cmd(m,"forward")
        down=cmd(a,"round");assert down[15:17]==[after[15]+1,after[16]],down
        fk(30,False)
        fresh=cmd(a,"round");assert fresh[19]==0 and fresh[15:17]==[after[15]+1,after[16]+1],fresh
        print("LOCK_MODIFIER_AND_FRESH_INPUT_PASS",flush=True)
        sys.exit(0)
    if keyboard_repeat=="dual-qt":
        # Two synthetic devices, two independent Qt event loops. Count actual
        # repeats in the clients, including after ownership changes.
        retained=ipc("status")["retain_workspace_focus"]
        assert retained==bool(int(focus_config))
        def switch(bank):
            if os.getenv("MYWM_TEST_DUAL_SLOT")=="1":
                slot=1 if bank=="normal" else 2
                ipc("workspace",bank="normal",slot=slot)
                wait(lambda:ipc("status")["slot"]==slot)
                return
            for code,pressed in ((125,True),(31,True),(31,False),(125,False)):
                ipc("key",code=code,pressed=pressed)
            wait(lambda:ipc("status")["bank"]==bank)
        def app(tag):
            old=windows()
            log=root/(tag+".log")
            proc=launch([root/"qt-keys"],dict(clientenv,QT_QPA_PLATFORM="wayland",WAYLAND_DEBUG="client"),
                        stdout=open(log,"w"),stderr=subprocess.STDOUT)
            ident=newwin(old)
            ipc("focus",id=ident)
            wait(lambda:windows()[ident]["focused"])
            def events():
                assert proc.poll() is None,tag
                text=log.read_text(errors="replace")
                return dict(down=text.count("A_DOWN 0"),repeat=text.count("A_DOWN 1"),up=text.count("A_UP 0"),
                            leave=len(re.findall(r"wl_keyboard[#@]\d+\.leave\(",text)))
            return ident,events
        def key(device,pressed):
            ipc("fixture-key",device=device,code=30,pressed=pressed)
        normal,a=app("normal")
        switch("special")
        special,b=app("special")
        for terminal in ("up","remove","pause"):
            switch("normal")
            ipc("focus",id=normal)
            wait(lambda:windows()[normal]["focused"])
            before,other=a(),b()
            key(1,True)
            wait(lambda:a()["repeat"]>before["repeat"])
            key(1,True)
            key(2,True)
            ipc("fixture-keyboard-remove",device=1)
            key(1,False)
            middle=a()
            wait(lambda:a()["repeat"]>middle["repeat"])
            held=a()
            assert held["down"]==before["down"]+1 and held["up"]==before["up"],(before,held)
            switch("special")
            wait(lambda:windows()[special]["focused"])
            if terminal=="up":key(2,False)
            elif terminal=="remove":ipc("fixture-keyboard-remove",device=2)
            else:ipc("fixture-keyboard-pause")
            key(2,False)
            if retained:
                wait(lambda:a()["up"]==before["up"]+1)
                assert a()["leave"]==before["leave"]
            else:
                wait(lambda:a()["leave"]>before["leave"])
            time.sleep(.2)
            stopped=a()
            time.sleep(2)
            assert a()==stopped,(terminal,stopped,a())
            assert b()["down"]==other["down"] and b()["repeat"]==other["repeat"],(terminal,other,b())
            # Ordinary focus transfers the held key in wl_keyboard.enter.
            # Its matching release precedes the fresh press in this bank.
            fresh=b()
            assert fresh["up"]==other["up"]+int(not retained),(terminal,other,fresh)
            key(2,True)
            wait(lambda:b()["repeat"]>fresh["repeat"])
            key(2,False)
            wait(lambda:b()["up"]==fresh["up"]+1)
            stopped=b()
            time.sleep(2)
            assert b()==stopped and stopped["down"]==other["down"]+1,(terminal,stopped,b())
            print("DUAL_KEYBOARD_QT_PASS",retained,terminal,flush=True)
        sys.exit(0)
    if keyboard_repeat=="qt":
        old=windows()
        qtenv=dict(clientenv,QT_QPA_PLATFORM="wayland")
        qt=launch([root/"qt-keys"],qtenv,stdout=subprocess.PIPE,stderr=open(root/"qt.err","w"),text=True,bufsize=1)
        q=lines(qt);id=newwin(old)
        ipc("focus",id=id);wait(lambda:windows()[id]["focused"])
        wait(lambda:cmd(m,"round")[0]>0)
        # No provider grab at physical down, install it before physical up.
        ipc("key",code=30,pressed=True)
        got=[]
        first=q.get(timeout=4);got.append(first);assert first=="A_DOWN 0",first
        time.sleep(.65)
        while not q.empty():got.append(q.get())
        assert any(line=="A_DOWN 1" for line in got),got
        cmd(m,"grab");g=cmd(m,"round")[7]
        ipc("key",code=30,pressed=False);wait(lambda:cmd(m,"round")[7]>g)
        # Drain already-delivered repeats from immediately before release.
        time.sleep(.15)
        while not q.empty():got.append(q.get())
        deadline=time.monotonic()+2;after=[]
        while time.monotonic()<deadline:
            try:after.append(q.get(timeout=.1))
            except queue.Empty:pass
        count=sum(line=="A_DOWN 1" for line in after)
        print("QT_NATIVE_REPEAT_POST_PHYSICAL_UP",count,"pre",sum(line=="A_DOWN 1" for line in got),"real_up",("A_UP 0" in got),flush=True)
        assert count==0 and "A_UP 0" in got,"real Qt continued repeating after physical up"
        sys.exit(0)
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
    if keyboard_repeat=="1":
        before=cmd(a,"round");assert len(before)==22,before
        # Delivered directly while no IME grab. The same still-focused editor
        # enables a grab during the physical hold (provider activation race).
        ipc("key",code=30,pressed=True)
        down=cmd(a,"round");assert down[15:17]==[before[15]+1,before[16]],(before,down)
        cmd(m,"grab")
        g=cmd(m,"round")[7]
        ipc("key",code=30,pressed=False)
        wait(lambda:cmd(m,"round")[7]>g)
        after=cmd(a,"round")
        # Provider consumes release without forwarding. A delivered press must
        # have a paired release regardless of a newly-installed IME grab.
        print("KEYBOARD_GRAB_RELEASE_RECEIPT",before[15:17],down[15:17],after[15:17],flush=True)
        time.sleep(2)
        later=cmd(a,"round")
        print("KEYBOARD_GRAB_AFTER2S",later[15:17],flush=True)
        assert later[15:17]==[before[15]+1,before[16]+1],"client repeat remains armed after physical release"

        # Press through an already active IME, then provider returns the press.
        before=cmd(a,"round");g=cmd(m,"round")[7]
        ipc("key",code=30,pressed=True);wait(lambda:cmd(m,"round")[7]>g)
        assert cmd(a,"round")[15:17]==before[15:17]
        cmd(m,"forward");down=cmd(a,"round");assert down[15:17]==[before[15]+1,before[16]]
        # Intentionally hold past negotiated repeat delay. No fake timeout-up.
        time.sleep(.65);assert cmd(a,"round")[15:17]==down[15:17]
        g=cmd(m,"round")[7];ipc("key",code=30,pressed=False);wait(lambda:cmd(m,"round")[7]>g)
        assert cmd(a,"round")[15:17]==[before[15]+1,before[16]+1]
        cmd(m,"forward");assert cmd(a,"round")[15:17]==[before[15]+1,before[16]+1]
        print("KEYBOARD_IME_RELEASE_NO_DUPLICATE_PASS",flush=True)
        # IME consumes the press. Destroy the grab before release; client must
        # not see this orphan key-up and the next press must remain normal.
        before=cmd(a,"round");g=cmd(m,"round")[7]
        ipc("key",code=30,pressed=True);wait(lambda:cmd(m,"round")[7]>g)
        cmd(m,"release");ipc("key",code=30,pressed=False)
        assert cmd(a,"round")[15:17]==before[15:17]
        ipc("key",code=30,pressed=True);ipc("key",code=30,pressed=False)
        assert cmd(a,"round")[15:17]==[before[15]+1,before[16]+1]
        print("KEYBOARD_IME_CONSUMED_NO_ORPHAN_PASS",flush=True)
        # Both physical events are available before the provider returns down.
        # Return only that exact down, never release: client gets a closed pair.
        cmd(m,"grab");before=cmd(a,"round");g=cmd(m,"round")[7]
        ipc("key",code=30,pressed=True);ipc("key",code=30,pressed=False)
        wait(lambda:cmd(m,"round")[7]>=g+2)
        assert cmd(a,"round")[15:17]==before[15:17]
        cmd(m,"forward-press")
        assert cmd(a,"round")[15:17]==[before[15]+1,before[16]+1]
        cmd(m,"forward");cmd(m,"forward-press")
        assert cmd(a,"round")[15:17]==[before[15]+1,before[16]+1]
        print("KEYBOARD_IME_DELAYED_DOWN_PAIR_PASS",flush=True)

        # Same-ms, immediate re-press: stale return from the already retired
        # hold cannot match the new actual down. Duplicate physical down never
        # reaches provider. Underlying client receives original event ordering.
        before=cmd(a,"round");g=cmd(m,"round")[7]
        def fk(code, down, dev=1, ms=123456):
            ipc("fixture-key",device=dev,code=code,pressed=down,time_ms=ms)
        fk(30,True);wait(lambda:cmd(m,"round")[7]>g);old=cmd(m,"round")[14]
        cmd(m,"forward");assert cmd(a,"round")[15:17]==[before[15]+1,before[16]]
        g=cmd(m,"round")[7];fk(30,True)
        assert cmd(m,"round")[7]==g
        fk(30,False);wait(lambda:cmd(m,"round")[7]>g)
        assert cmd(a,"round")[15:17]==[before[15]+1,before[16]+1]
        fk(30,True);new=cmd(m,"round");assert new[14]!=old and new[15]==old,(old,new)
        cmd(m,"forward-prev");assert cmd(a,"round")[15:17]==[before[15]+1,before[16]+1]
        cmd(m,"forward");assert cmd(a,"round")[15:17]==[before[15]+2,before[16]+1]
        fk(30,False);assert cmd(a,"round")[15:17]==[before[15]+2,before[16]+2]
        print("KEYBOARD_SAME_MS_REPRESS_STALE_DENIED",old,new[14],flush=True)

        # Real hardware handling path with two independent synthetic devices.
        cmd(m,"release");before=cmd(a,"round")
        fk(30,False,2);assert cmd(a,"round")[15:17]==before[15:17]
        fk(30,True,1);fk(30,True,2)
        assert cmd(a,"round")[15:17]==[before[15]+1,before[16]]
        ipc("fixture-keyboard-remove",device=1)
        assert cmd(a,"round")[15:17]==[before[15]+1,before[16]]
        ipc("fixture-keyboard-remove",device=2)
        assert cmd(a,"round")[15:17]==[before[15]+1,before[16]+1]
        fk(30,True,1);ipc("fixture-keyboard-pause")
        assert cmd(a,"round")[15:17]==[before[15]+2,before[16]+2]
        fk(30,False,1);assert cmd(a,"round")[15:17]==[before[15]+2,before[16]+2]
        fk(30,True,1);fk(30,False,1)
        assert cmd(a,"round")[15:17]==[before[15]+3,before[16]+3]
        print("KEYBOARD_DEVICE_UNPLUG_PAUSE_PAIR_PASS",flush=True)

        # Shift physically delivered before a grab remains paired. No false
        # depressed state or unmatched up leaks across release ownership.
        before=cmd(a,"round");fk(42,True)
        shifted=cmd(a,"round");assert shifted[17:19]==[before[17]+1,before[18]] and shifted[19]!=0,shifted
        cmd(m,"grab");fk(42,False)
        shifted=cmd(a,"round");assert shifted[17:19]==[before[17]+1,before[18]+1] and shifted[19]==0,shifted
        cmd(m,"forward");assert cmd(a,"round")[17:19]==shifted[17:19]
        print("KEYBOARD_SHIFT_RELEASE_MODIFIER_PASS",flush=True)

        # A consumed key must not appear in the enter key-array of a new focus.
        before=cmd(a,"round");fk(30,True);assert cmd(a,"round")[15:17]==before[15:17]
        b,bid=editor();b0=focus(b,bid)
        assert b0[20]==0,b0
        fk(30,False);assert cmd(b,"round")[15:17]==b0[15:17]
        cmd(m,"release")
        # Conversely a genuine client-admitted held key follows core focus and
        # has a matching release in the new client's advertised pressed array.
        focus(a,aid);before=cmd(a,"round");fk(30,True)
        assert cmd(a,"round")[15:17]==[before[15]+1,before[16]]
        b0=focus(b,bid);assert b0[20]>0,b0
        fk(30,False);assert cmd(b,"round")[16]==b0[16]+1
        print("KEYBOARD_FOCUS_CONSUMED_VS_ADMITTED_PASS",flush=True)

        # The private internal lock legitimately removes core focus. Its
        # synthetic physical release stays local; no key leaks to old editor.
        before=cmd(b,"round");fk(30,True)
        ipc("lock");wait(lambda:ipc("status")["locked"])
        locked=cmd(b,"round");assert locked[21]>before[21],(before,locked)
        fk(30,False)
        assert cmd(b,"round")[15:17]==[before[15]+1,before[16]]
        print("KEYBOARD_LOCK_RELEASE_STAYS_LOCAL_PASS",flush=True)
        sys.exit(0)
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
