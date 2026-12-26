"""Private synthetic Qt-to-Qt drag over real nested Wayland.
No user display, real input, selected file or device; synthetic IPC is the
existing isolated compositor input path and exercises actual QDrag.
"""
import json, os, pathlib, queue, re, shutil, socket, subprocess, sys, threading, time
binary, root = map(pathlib.Path, sys.argv[1:3])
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
         DBUS_SESSION_BUS_ADDRESS=f"unix:path={runtime}/bus",DBUS_SYSTEM_BUS_ADDRESS=f"unix:path={runtime}/no-system-bus",LIBGL_ALWAYS_SOFTWARE="1",LP_NUM_THREADS="1",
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
    # The only portal is the exact private bus and document mount from
    # the ordinary-user outer orchestrator. Child cannot access /dev/fuse.
    assert os.environ.get("MYWM_DND_HOST_PORTAL")=="1"
    assert os.environ.get("DBUS_SESSION_BUS_ADDRESS")==env["DBUS_SESSION_BUS_ADDRESS"]
    assert os.environ["MYWM_DND_PARENT_MOUNT_NS"]!=os.readlink("/proc/self/ns/mnt")
    assert (runtime/"bus").is_socket() and os.path.ismount(runtime/"doc")
    mounts=[]
    for line in pathlib.Path("/proc/self/mountinfo").read_text().splitlines():
        left,right=line.split(" - ",1)
        fields=left.split()
        if fields[4]==str(runtime/"doc"):
            mounts.append((fields[2],fields[3],right.split()))
    expected=(os.environ["MYWM_DND_EXPECT_DEVICE"],os.environ["MYWM_DND_EXPECT_ROOT"])
    # Recursive root/work binds and the explicit document bind can stack
    # multiple views of the SAME private filesystem at this exact path.
    # Every view must identify the verified outer FUSE instance; separately
    # verify the device of the actual visible mount.
    assert mounts and all((device,mount_root)==expected and f[0:2]==["fuse.portal","portal"]
                          and f"user_id={os.getuid()}" in f[2].split(",") for device,mount_root,f in mounts),mounts
    visible=os.stat(runtime/"doc").st_dev
    assert f"{os.major(visible)}:{os.minor(visible)}"==expected[0]
    print("PRIVATE_DOCUMENT_TRANSFER_PORTAL_READY",flush=True)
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
    def stats():
        with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as s:
            s.settimeout(4);s.connect(str(runtime/f"mywm-{display}.stats"))
            return json.loads(s.makefile().read())
    wait(lambda:(runtime/f"mywm-{display}.stats").is_socket())
    def wait_drag(before):
        wait(lambda:(v if (v:=stats())["drags"]==before+1 and v["drag_active"] else None))

    payload=root/"payload.txt";payload.write_text("private dnd fixture\n")
    qt_env=dict(clientenv,QT_QPA_PLATFORM="wayland",QT_QPA_PLATFORMTHEME="",QT_STYLE_OVERRIDE="",WAYLAND_DEBUG="client")
    qt_env.pop("MYWM_QT_THEME_DEFAULT",None)
    def client(kind,action,label=None):
        old=set(windows())
        p=launch([root/"client",kind,payload,action],qt_env,stdout=subprocess.PIPE,
                 stderr=open(root/f"{label or kind+'-'+action}.err","w"),text=True,bufsize=1)
        q=lines(p);get(q,"READY")
        diff=wait(lambda: set(windows())-old);assert len(diff)==1,diff
        wid=diff.pop()
        def mapped():
            rect=windows().get(wid,{}).get("rect")
            return rect and rect[2]>50 and rect[3]>50
        wait(mapped)
        return p,q,wid
    def center(w):
        x,y,width,height=windows()[w]["rect"]
        return x+width//2,y+height//2
    def move(x,y):ipc("pointer",x=int(x),y=int(y))
    def button(pressed):ipc("button",code=272,pressed=pressed)
    def expect(q,name,value=None):
        line=get(q,name)
        if value is not None: assert int(line[1])==value,line
    def stop_client(p):
        p.terminate();p.wait(timeout=5)
    if os.environ.get("MYWM_DND_TEST_MINIMIZE_TARGET_ONLY")=="1":
        source=client("source","copy","minimize-source")
        target=client("target","copy","minimize-target")
        peer=client("target","copy","minimize-peer")
        sid,tid,pid=source[2],target[2],peer[2]
        sx,sy=center(sid);tx,ty=center(tid)
        assert len({center(w) for w in (sid,tid,pid)})==3,windows()
        before=stats()["drags"]
        move(sx,sy);button(True);expect(source[1],"PRESS")
        move(sx+18,sy);expect(source[1],"START");wait_drag(before)
        move(tx,ty);expect(target[1],"ENTER",1)
        trace=root/"minimize-target.err"
        def events(name):
            return len(re.findall(r"wl_data_device#\d+\."+name+r"\(",trace.read_text(errors="replace")))
        wait(lambda:events("enter")>0)
        # Give the real client's accept/set_actions a dispatch opportunity,
        # then require an actual wire leave before another input event.
        time.sleep(.15)
        left=events("leave")
        ipc("minimize",id=tid)
        wait(lambda:events("leave")>left)
        assert windows()[tid]["rect"] is None and stats()["drag_active"]
        print("MINIMIZE_DND_TARGET_LEAVES_WITHOUT_INPUT",flush=True)
        # The original source stays active and can deliver the exact same
        # offered URL/bytes to the newly retiled independent peer.
        move(*center(pid));expect(peer[1],"ENTER",1);time.sleep(.15)
        button(False);expect(peer[1],"DROP",1);expect(source[1],"RESULT",1)
        assert not stats()["drag_active"]
        try:
            unexpected=target[1].get(timeout=.25)
        except queue.Empty:
            pass
        else:
            raise AssertionError(("unexpected hidden target event",unexpected))
        print("MINIMIZE_DND_SOURCE_RETARGETS_VISIBLE_PEER",flush=True)
        print("MINIMIZE_DND_TARGET_WAYLAND_PASS",flush=True)
        sys.exit(0)
    if os.environ.get("MYWM_DND_TEST_FIRST_CROSS_ONLY")=="1":
        source=client("source","copy","first-cross-source")
        target=client("target","copy","first-cross-target")
        sx,sy=center(source[2]);tx,ty=center(target[2])
        assert abs(sx-tx)+abs(sy-ty)>48,windows()
        before=stats()["drags"]
        move(sx,sy);button(True);expect(source[1],"PRESS")
        held=True
        try:
            # This one motion crosses the real surface boundary while the
            # source's implicit press grab holds. QDrag starts from that
            # actual Qt mouse motion; do not nudge the target afterward.
            move(tx,ty);expect(source[1],"START");wait_drag(before)
            expect(target[1],"ENTER",1)
            # The offer must reach and be accepted by the independent Qt
            # target BEFORE release, not on the release re-hit-test.
            trace=root/"first-cross-target.err"
            def accepted():
                raw=trace.read_text(errors="replace")
                enters=re.findall(r'wl_data_device#\d+\.enter\([^\n]*wl_data_offer#(\d+)\)',raw)
                if len(enters)!=1:return False
                offer=re.escape("wl_data_offer#"+enters[0])
                # Match the exact receiver offer, not a previous clipboard
                # offer or arbitrary action. Copy may be one of several
                # supported actions; the target can legitimately use the
                # portal URI alias or plain text/uri-list.
                accepted=re.findall(offer+r'\.accept\(\d+, (nil|"[^"]+")\)',raw)
                actions=re.findall(offer+r'\.set_actions\((\d+), (\d+)\)',raw)
                chosen=re.findall(offer+r'\.action\((\d+)\)',raw)
                return bool(accepted and accepted[-1] in ('"text/uri-list"', '"application/vnd.portal.filetransfer"')
                    and actions and int(actions[-1][0])&1 and int(actions[-1][1])==1
                    and chosen and int(chosen[-1])==1)
            wait(accepted)
            assert stats()["drag_active"] and center(target[2])==(tx,ty)
            print("FIRST_CROSS_TARGET_ACCEPTED_BEFORE_RELEASE_NO_NUDGE",flush=True)
            button(False);held=False
            expect(target[1],"DROP",1);expect(source[1],"RESULT",1)
            assert not stats()["drag_active"]
            print("FIRST_CROSS_NATIVE_QT_URI_AND_BYTES_PASS",flush=True)
        finally:
            if held:
                for pressed in (True,False):
                    ipc("key",code=1,pressed=pressed)
                button(False)
        sys.exit(0)
    # Test copy and explicit move negotiation. The target validates actual URL and bytes.
    for action,value in (("copy",1),("move",2)):
        source=client("source",action);target=client("target",action)
        sid=source[2];tid=target[2]
        sx,sy=center(sid);tx,ty=center(tid)
        assert abs(sx-tx)+abs(sy-ty)>30,(windows(),sx,sy,tx,ty)
        before=stats()["drags"]
        move(sx,sy);button(True);expect(source[1],"PRESS")
        move(sx+18,sy);expect(source[1],"START")
        wait_drag(before)
        move(tx,ty)
        expect(target[1],"ENTER",value)
        # Allow actual target's wl_data_offer.set_actions/accept to dispatch.
        time.sleep(.15)
        button(False)
        expect(target[1],"DROP",value);expect(source[1],"RESULT",value)
        print("QT_NATIVE_DND_"+action.upper()+"_PASS",flush=True)
        stop_client(source[0]);stop_client(target[0])
        wait(lambda:sid not in windows() and tid not in windows())
    source=client("source","copy");target=client("target","copy")
    sx,sy=center(source[2]);tx,ty=center(target[2])
    def begin_drag():
        before=stats()["drags"]
        move(sx,sy);button(True);expect(source[1],"PRESS")
        move(sx+18,sy);expect(source[1],"START")
        wait_drag(before)
        move(tx,ty);expect(target[1],"ENTER",1);time.sleep(.15)
    def drawer():
        # Private default Super+A opens/closes the compositor drawer.
        for code,pressed in ((125,True),(30,True),(30,False),(125,False)):
            ipc("key",code=code,pressed=pressed)
    def escape():
        ipc("key",code=1,pressed=True)
        ipc("key",code=1,pressed=False)
    def no_drop(label):
        try:
            unexpected=target[1].get(timeout=.25)
        except queue.Empty:
            pass
        else:
            raise AssertionError((label,unexpected))
    # Escape must win even when release immediately follows it, before
    # the source can process or send a Wayland destruction request.
    begin_drag();escape();button(False)
    expect(source[1],"RESULT",0)
    assert not stats()["drag_active"]
    no_drop("unexpected drop after Escape")
    # Also exercise the cancellation drain while the physical button is
    # still down. A source may disappear before its user releases it.
    begin_drag();escape()
    expect(source[1],"RESULT",0)
    assert not stats()["drag_active"]
    move(tx-8,ty)
    button(False)
    assert not stats()["drag_active"]
    no_drop("unexpected drop while draining cancelled drag")
    begin_drag();button(False)
    expect(target[1],"DROP",1);expect(source[1],"RESULT",1)
    print("QT_NATIVE_DND_ESCAPE_CANCEL_AND_RELEASE_PASS",flush=True)
    begin_drag();drawer();button(False)
    expect(source[1],"RESULT",0)
    assert not stats()["drag_active"]
    no_drop("unexpected drop behind modal")
    drawer()
    begin_drag();button(False)
    expect(target[1],"DROP",1);expect(source[1],"RESULT",1)
    print("QT_NATIVE_DND_MODAL_CANCEL_AND_RELEASE_PASS",flush=True)
    print("DND_QT_PASS",flush=True)
finally:
    for proc in reversed(processes):
        if proc.poll() is None: proc.terminate()
    for proc in reversed(processes):
        try: proc.wait(timeout=4)
        except subprocess.TimeoutExpired: proc.kill();proc.wait()
