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
    # No host D-Bus name or document grants: all private config/cache,
    # private mount namespace, private bus socket. Test the actual Qt file
    # transfer portal rather than relying on a pretend MIME response.
    bus_config=root/"bus.conf"
    bus_config.write_text(f"""<busconfig><type>session</type>
      <listen>{env['DBUS_SESSION_BUS_ADDRESS']}</listen><auth>EXTERNAL</auth>
      <policy context="default"><allow send_destination="*"/><allow receive_sender="*"/>
      <allow own="*"/></policy></busconfig>""")
    # Do not include inherited session service directories or systemd
    # activation. Explicit private helpers are the only portal services.
    bus=launch(["dbus-daemon",f"--config-file={bus_config}","--nofork"],env,
               stdout=open(root/"bus.log","w"),stderr=subprocess.STDOUT)
    wait(lambda:(runtime/"bus").is_socket())
    permission_store=launch(["/usr/lib/xdg-permission-store"],env,
                            stdout=open(root/"permissions.log","w"),stderr=subprocess.STDOUT)
    def name_owned(name):
        result=subprocess.run(["gdbus","call","--session","--dest","org.freedesktop.DBus",
            "--object-path","/org/freedesktop/DBus","--method","org.freedesktop.DBus.NameHasOwner",
            name],env=env,capture_output=True,text=True,timeout=2)
        return result.returncode==0 and "true" in result.stdout
    wait(lambda:name_owned("org.freedesktop.impl.portal.PermissionStore"),8)
    portal=launch(["/usr/lib/xdg-document-portal","--verbose"],env,
                  stdout=open(root/"documents.log","w"),stderr=subprocess.STDOUT)
    def portal_ready():
        if portal.poll() is not None:
            raise AssertionError("private Documents portal exited: "+(root/"documents.log").read_text(errors="replace"))
        return name_owned("org.freedesktop.portal.Documents")
    wait(portal_ready,8)
    interface=subprocess.check_output(["gdbus","introspect","--session","--dest",
        "org.freedesktop.portal.Documents","--object-path","/org/freedesktop/portal/documents"],
        env=env,text=True,timeout=4)
    assert all(s in interface for s in ("org.freedesktop.portal.FileTransfer","StartTransfer","RetrieveFiles")),interface
    wait(lambda:os.path.ismount(runtime/"doc"),5)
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
    def client(kind,action):
        old=set(windows())
        p=launch([root/"client",kind,payload,action],qt_env,stdout=subprocess.PIPE,
                 stderr=open(root/f"{kind}-{action}.err","w"),text=True,bufsize=1)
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
    begin_drag();drawer();button(False)
    expect(source[1],"RESULT",0)
    assert not stats()["drag_active"]
    try:
        unexpected=target[1].get(timeout=.25)
    except queue.Empty:
        pass
    else:
        raise AssertionError(("unexpected drop behind modal",unexpected))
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
