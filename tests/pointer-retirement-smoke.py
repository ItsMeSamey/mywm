"""Private pointer device retirement fixture; actual native client wire and accepted DnD."""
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
    outer=dict(env,WAYLAND_DISPLAY="transient-parent")
    for key in ("MYWM_PRIVATE_IME_FIXTURE","MYWM_PRIVATE_IME_SERVER_FD","MYWM_IME_EXEC"):outer.pop(key,None)
    denial=os.getenv("MYWM_POINTER_RETIREMENT_DENIAL")=="1"
    if denial:
        wm=launch([binary],outer,stdout=open(root/"wm.log","w"),stderr=subprocess.STDOUT)
    else:
        server,provider=socket.socketpair()
        outer.update(MYWM_PRIVATE_IME_FIXTURE="1",MYWM_PRIVATE_IME_SERVER_FD=str(server.fileno()))
        wm=launch([binary,"--test-ime-private"],outer,pass_fds=(server.fileno(),),stdout=open(root/"wm.log","w"),stderr=subprocess.STDOUT)
        server.close()
        # No real IME or external network; keep owned untrusted peer FD alive.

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
    if denial:
        for request in (dict(action="fixture-pointer-remove",device=1),
                        dict(action="fixture-button",device=1,code=272,pressed=True)):
            with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as conn:
                conn.settimeout(3);conn.connect(str(ctl))
                conn.sendall(json.dumps(request).encode()+b"\n")
                reply=json.loads(conn.makefile().readline())
            assert reply=={"ok":False,"error":"private keyboard fixture required"},reply
        print("PRIVATE_POINTER_RETIREMENT_DENIED_NORMAL_SESSION",flush=True)
        sys.exit(0)
    def place(ident):
        x,y,w,h=windows()[ident]["rect"]
        ipc("pointer",x=x+max(1,w//3),y=y+max(1,h//3))
    def edge(dev,pressed,code=272):
        ipc("fixture-button",device=dev,code=code,pressed=pressed)
    def remove(dev):
        ipc("fixture-pointer-remove",device=dev)
    def counts(pair):
        s=command(pair,"status");return (s[1],s[8],s[9])
    old=os.getenv("MYWM_POINTER_RETIREMENT_EXPECT_OLD")=="1"
    extra=os.getenv("MYWM_POINTER_RETIREMENT_EXTRA")=="1"
    a=client();b=client();aid=a[2];bid=b[2]
    for gone in (() if extra else (1,2)):
        live=3-gone
        ipc("focus",id=aid);place(aid);before=counts(a)
        edge(1,True);edge(2,True);started=counts(a)
        remove(gone);partial=counts(a);place(bid)
        assert counts(a)[0]==0 and counts(b)[0]!=0,(counts(a),counts(b))
        edge(live,False);done=counts(a)
        print("POINTER_REMOVE_NONFINAL",gone,before,started,partial,done,flush=True)
        assert started[1:]==(before[1]+(2 if old else 1),before[2])
        assert partial[1:]==started[1:] and done[1:]==(started[1],started[2]+1)
    # A separate secondary code disappears. The genuine left ClickGrab
    # must retain the original client, release only right and finish left
    # normally even when motion goes to a different client.
    if extra:
        for first_dev in (1,2):
            second_dev=3-first_dev
            def both(pair):return tuple(command(pair,"status")[8:12])
            ipc("focus",id=aid);place(aid);before=both(a);before_peer=both(b)
            edge(first_dev,True);edge(second_dev,True,273);started=both(a)
            remove(second_dev);partial=both(a);place(bid)
            assert counts(a)[0]==0 and counts(b)[0]!=0,(counts(a),counts(b))
            assert started==(before[0]+1,before[1],before[2]+1,before[3]),(before,started)
            assert partial==(started[0],started[1],started[2],started[3]+(0 if old else 1)),(started,partial)
            if old:edge(second_dev,False,273)
            edge(first_dev,False)
            done=both(a)
            assert done==(started[0],started[1]+1,started[2],started[3]+1),(started,done)
            assert both(b)==before_peer
            print("POINTER_REMOVE_DISTINCT_ORDINARY",first_dev,before,started,partial,done,flush=True)
    # Sole physical owner disappears, or a supported private source
    # invokes the real suspend cleanup with both same-code owners held.
    ipc("focus",id=aid);place(aid);before_b=counts(b);before_a=counts(a)
    edge(1,True)
    if extra:
        edge(2,True);ipc("fixture-keyboard-pause")
    else:remove(1)
    place(bid);after=counts(b);after_a=counts(a)
    assert after_a[1:]==(before_a[1]+(2 if old and extra else 1),before_a[2]),(before_a,after_a)
    if not old:assert after_a[0]!=0,(before_a,after_a)
    print("POINTER_PAUSE_FINAL" if extra else "POINTER_REMOVE_FINAL",before_b,after,flush=True)
    assert after[1:]==before_b[1:]
    assert (after[0]!=0) if old else (after[0]==0),(before_b,after)
    if old:
        # Explicit fixture-only recovery of the confirmed missing release.
        edge(1,False)
        if extra:edge(2,False)
        place(bid)
    fresh=counts(b);edge(2,True);edge(2,False)
    assert counts(b)[1:]==(fresh[1]+1,fresh[2]+1),(fresh,counts(b))
    if extra:
        # A physically held deferred right replay and ordinary raw left
        # remain distinct ledgers. The same-code second right owner must
        # enter the existing deferred ledger, never produce a raw duplicate.
        for pause in (False,True):
            ipc("focus",id=aid);place(aid)
            menu_before=command(a,"status")
            edge(1,True,273)
            wait(lambda:command(a,"status")[10]==menu_before[10]+1)
            menu=command(a,"popup 1 0");assert menu[0]==1 and menu[12]>0,(menu_before,menu)
            edge(1,False,273)
            base=command(a,"status");before=tuple(base[8:12]);peer=tuple(command(b,"status")[8:12])
            place(aid);edge(1,True,273)
            wait(lambda:command(a,"status")[5]==base[5]+1)
            assert tuple(command(a,"status")[8:12])==before
            command(a,"clear")
            admitted=wait(lambda:v if (v:=tuple(command(a,"status")[8:12]))==(before[0],before[1],before[2]+1,before[3]) else None)
            edge(2,True,273);edge(2,True,272)
            assert tuple(command(a,"status")[8:12])==(admitted[0]+1,admitted[1],admitted[2],admitted[3])
            place(bid)
            if pause:ipc("fixture-keyboard-pause")
            else:remove(2)
            left_lost=tuple(command(a,"status")[8:12])
            if not pause:
                assert counts(a)[0]==0 and counts(b)[0]!=0
                assert left_lost==(admitted[0]+1,admitted[1]+(0 if old else 1),admitted[2],admitted[3]),left_lost
                if old:edge(2,False,272)
                edge(1,False,273)
                done=tuple(command(a,"status")[8:12])
                assert done==(admitted[0]+1,admitted[1]+1,admitted[2],admitted[3]+1),done
            else:
                if old:edge(2,False,272)
                else:assert counts(a)[0]!=0 and counts(b)[0]==0,(counts(a),counts(b))
            assert tuple(command(b,"status")[8:12])==peer
            place(bid);fresh=counts(b);edge(2,True);edge(2,False)
            assert counts(b)[1:]==(fresh[1]+1,fresh[2]+1),(fresh,counts(b))
            print("POINTER_RAW_DEFERRED_RETIREMENT",pause,before,admitted,left_lost,flush=True)
    for pair in (a,b):
        pair[0].terminate();pair[0].wait(timeout=3)
    wait(lambda:not windows())
    fields=("activated suspended configs attaches frames pending under started serial sent finished cancelled "
            "source_action enters leaves drops received last_enter last_leave last_drop last_finish "
            "live_generation live_action icon_frames").split()
    def raw(tag,kind,path,destination):
        before=set(windows())
        p=launch([root/"raw-client",kind,str(path),str(destination)],dict(clientenv,WAYLAND_DEBUG="client"),
                 stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=open(root/(tag+".wire"),"w"),text=True,bufsize=1)
        q=lines(p);get(q,"READY");pair=(p,q,None)
        row=command(pair,"make");assert len(row)==len(fields)
        ident=wait(lambda:next(iter(set(windows())-before),None))
        return p,q,ident
    def dstatus(pair,cmd="status"):
        values=command(pair,cmd);assert len(values)==len(fields)
        return dict(zip(fields,values))
    def no_drop(source,target,path,content,destination,tag):
        row=dstatus(target);src=dstatus(source)
        assert row["drops"]==row["received"]==src["sent"]==src["finished"]==0,(row,src)
        assert not destination.exists() and not destination.is_symlink() and path.read_bytes()==content
        wire=(root/(tag+"-target.wire")).read_text(errors="replace")
        assert not re.search(r"wl_data_device[#@]\d+\.drop\(\)",wire)
    for tag in (("secondary","pause") if extra else ("nonfinal","final")):
        nonfinal=tag=="nonfinal"
        preserve=tag in ("nonfinal","secondary")
        path=root/(tag+"-payload.txt");content=("fixture-owned retirement "+tag+"\n").encode()
        with path.open("xb") as stream:stream.write(content)
        destination=root/(tag+"-output.txt")
        source=raw(tag+"-source","source",path,root/(tag+"-unexpected.txt"))
        target=raw(tag+"-target","target",path,destination)
        ipc("focus",id=source[2]);place(source[2]);wait(lambda:dstatus(source)["under"])
        dstatus(source,"arm");edge(1,True)
        started=wait(lambda:v if (v:=dstatus(source))["started"]==1 else None)
        source_wire=(root/(tag+"-source.wire")).read_text(errors="replace")
        assert re.search(r"wl_pointer[#@]\d+\.button\("+str(started["serial"])+r",\s*\d+,\s*272,\s*1\)",source_wire)
        assert len(re.findall(r"wl_data_device[#@]\d+\.start_drag\(",source_wire))==1
        place(target[2]);accepted=wait(lambda:v if (v:=dstatus(target))["live_generation"] and v["live_action"]==1 else None)
        if nonfinal:edge(2,True)
        if tag=="secondary":
            edge(2,True,273);remove(2)
        elif tag=="pause":ipc("fixture-keyboard-pause")
        else:remove(1)
        if preserve or old:
            # Nonfinal owner removal must keep the accepted drag alive.
            # Old sole-owner removal also strands the drag; prove it before
            # explicit Escape cleanup, never convert removal into a drop.
            time.sleep(.12)
            src=dstatus(source);dst=dstatus(target)
            assert src["cancelled"]==0 and dst["live_generation"]==accepted["live_generation"],(src,dst)
            no_drop(source,target,path,content,destination,tag)
            ipc("key",code=1,pressed=True);ipc("key",code=1,pressed=False)
            if tag=="secondary":
                # A different-code lost button must not end a live drag
                # while the actual original left owner remains held.
                if old:edge(2,False,273)
                edge(1,False)
            else:
                if old:edge(1,False)
                if nonfinal:edge(2,False)
        else:
            wait(lambda:dstatus(source)["cancelled"]==1)
            wait(lambda:not dstatus(target)["live_generation"])
        done=wait(lambda:v if (v:=dstatus(source))["cancelled"]==1 else None)
        no_drop(source,target,path,content,destination,tag)
        print("RAW_DND_POINTER_RETIREMENT",tag,started["serial"],accepted["live_generation"],done["cancelled"],flush=True)
        for pair in (source,target):
            p=pair[0];p.stdin.write("quit\n");p.stdin.flush();assert p.wait(timeout=3)==0
        wait(lambda:not windows())
    print("POINTER_RETIREMENT_BASELINE_CONFIRMED" if old else "POINTER_RETIREMENT_REGRESSION_PASS",flush=True)

finally:
    for p in reversed(processes):
        if p.poll() is None:p.terminate()
    for p in reversed(processes):
        try:p.wait(timeout=3)
        except subprocess.TimeoutExpired:p.kill();p.wait()
