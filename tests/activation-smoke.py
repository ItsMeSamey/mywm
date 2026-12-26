"""Private activation token admission, transfer, expiry and idle timer fixture."""
import json, os, pathlib, queue, re, shutil, socket, struct, subprocess, sys, threading, time, zlib
binary, root = map(pathlib.Path, sys.argv[1:])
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
    def stats():
        with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as s:
            s.settimeout(4);s.connect(str(runtime/f"mywm-{display}.stats"));return json.loads(s.makefile().read())
    def windows():return {w["id"]:w for w in ipc("windows")}
    def focus(w):
        ipc("focus",id=w);wait(lambda:windows()[w]["focused"])
    def command(action,index=0):
        p.stdin.write(f"{action} {index}\n");p.stdin.flush();return get(q,"DONE "+action,10)
    def make(index):
        previous=set(windows());command("make",index);new=wait(lambda:set(windows())-previous);assert len(new)==1;return new.pop()
    placement_only=os.environ.get("MYWM_TEST_PLACEMENT_ONLY")=="1"
    if placement_only:
        # First window's explicit launch intent starts in Normal 2 even
        # though Normal 1 is currently visible.
        clientenv=dict(clientenv,MYWM_LAUNCH_WORKSPACE="1")
    p=launch([root/"client"],clientenv,stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=open(root/"client.err","w"),text=True,bufsize=1)
    q=lines(p);get(q,"READY");a=make(0)
    if placement_only:
        assert windows()[a]["workspace"]==1 and windows()[a]["rect"] is None,windows()
        ipc("move_workspace",id=a,workspace=5)
        ipc("workspace",workspace=8)
        ipc("workspace",workspace=0)
        # Same hidden client creates independent surface with stale Normal
        # launch hint. It must use remembered Special 4 instead.
        b=make(1)
        assert ipc("status")["workspace"]==0,ipc("status")
        assert windows()[a]["workspace"]==5 and windows()[b]["workspace"]==8,windows()
        assert all(w["rect"] is None and not w["focused"] for w in windows().values()),windows()
        ipc("workspace",workspace=8)
        wait(lambda:windows()[b]["focused"] and windows()[b]["rect"])
        print("UNIVERSE_CLIENT_WINDOW_AFFINITY_STALE_LAUNCH_HINT",flush=True)
        p.stdin.write("quit\n");p.stdin.flush();p.wait(timeout=3);assert p.returncode==0
        raise SystemExit(0)
    b=make(1)
    if os.environ.get("MYWM_TEST_GEOMETRY_FOCUS_ONLY")=="1":
        def counts(i):
            return dict(zip(("keye","keyl","keys","ptre","ptrl","motions","buttons","axes"),
                            map(int,command("status",i)[-8:])))
        def point(w):
            x,y,width,height=windows()[w]["rect"]
            return dict(x=x+width//2,y=y+height//2)
        # Actual pointer motion focuses B. Explicit keyboard focus A is
        # deliberately different from the stationary pointer target.
        ipc("pointer",**point(b))
        wait(lambda:windows()[b]["focused"])
        assert counts(1)["ptre"]>0
        focus(a)
        before=counts(0);other=counts(1)
        assert before["keye"]>0 and windows()[a]["focused"]
        rect=windows()[a]["rect"]
        pos=ipc("pointer_position")
        # The client grows the actual SHM buffer and committed geometry
        # without input, traversing the compositor's cached-bbox change gate.
        command("geometry-grow",0)
        after=counts(0);post_other=counts(1)
        assert windows()[a]["focused"] and not windows()[b]["focused"],windows()
        assert after["keyl"]==before["keyl"],(before,after)
        assert windows()[a]["rect"][2]==rect[2]+8,(rect,windows()[a])
        assert ipc("pointer_position")==pos
        assert all(post_other[k]==other[k] for k in ("ptre","ptrl","motions")),(other,post_other)
        # Now change the geometry of the actual pointer target B. The
        # surface origin moves left eight logical units (Space render_location
        # = window location - geometry.loc), while the pointer stays fixed.
        # Exact wl_fixed_t motion coordinates must increase by eight units.
        old_local=tuple(map(int,command("pointer-coordinates",1)[-2:]))
        target_rect=windows()[b]["rect"]
        command("geometry-shift",1)
        affected=counts(1);local=tuple(map(int,command("pointer-coordinates",1)[-2:]))
        assert windows()[a]["focused"] and not windows()[b]["focused"],windows()
        assert counts(0)["keyl"]==after["keyl"]
        assert windows()[b]["rect"][2]==target_rect[2]+16,(target_rect,windows()[b])
        assert ipc("pointer_position")==pos
        assert affected["ptre"]==post_other["ptre"] and affected["ptrl"]==post_other["ptrl"]
        assert affected["motions"]>post_other["motions"],(post_other,affected)
        assert local==(old_local[0]+8*256,old_local[1]),(old_local,local)
        print("AFFECTED_GEOMETRY_POINTER_LOCAL_COORDINATES_PRESERVED_KEYBOARD_FOCUS",flush=True)
        # A pure xdg geometry change can already be current before the
        # handler's before/after cached-bbox comparison. Keep the same
        # buffer (no new attach), change the origin another eight units.
        # This must also reconcile real local coordinates, without an
        # application losing keyboard focus or a pointer enter/leave pair.
        same_buffer_attaches=int(command("status",1)[9])
        unchanged_bbox_rect=windows()[b]["rect"]
        assert int(command("geometry-origin-only",1)[9])==same_buffer_attaches
        pure=counts(1);pure_local=tuple(map(int,command("pointer-coordinates",1)[-2:]))
        assert int(command("status",1)[9])==same_buffer_attaches
        assert windows()[a]["focused"] and not windows()[b]["focused"]
        assert counts(0)["keyl"]==after["keyl"]
        assert windows()[b]["rect"][2]==unchanged_bbox_rect[2]-8,(unchanged_bbox_rect,windows()[b])
        assert ipc("pointer_position")==pos
        assert pure["ptre"]==affected["ptre"] and pure["ptrl"]==affected["ptrl"]
        assert pure["motions"]>affected["motions"],(affected,pure)
        assert pure_local==(local[0]+8*256,local[1]),(local,pure_local)
        print("SAME_BUFFER_XDG_GEOMETRY_POINTER_COORDINATES_UPDATED_WITHOUT_KEYBOARD_TRANSFER",flush=True)
        # Genuine subsequent pointer movement still selects B and is
        # delivered to the real pointer target; no fake focus suppression.
        pt=point(b);pt["x"]+=1
        ipc("pointer",**pt)
        wait(lambda:windows()[b]["focused"])
        assert counts(0)["keyl"]>after["keyl"]
        assert counts(1)["motions"]>pure["motions"]
        print("CLIENT_GEOMETRY_COMMIT_PRESERVED_KEYBOARD_FOCUS_AND_REAL_POINTER_TRANSFER",flush=True)
        p.stdin.write("quit\n");p.stdin.flush();p.wait(timeout=3);assert p.returncode==0
        raise SystemExit(0)
    if os.environ.get("MYWM_TEST_UNIVERSE_ONLY")=="1":
        def counts(i):
            return dict(zip(("keye","keyl","keys","ptre","ptrl","motions","buttons","axes"),
                            map(int,command("status",i)[-8:])))
        def point(w):
            x,y,width,height=windows()[w]["rect"]
            return dict(x=x+width//2,y=y+height//2)
        ipc("move_workspace",id=b,workspace=5)
        focus(a)
        command("token",0)
        assert stats()["activation_tokens"]==1
        ipc("workspace",workspace=1) # same bank, token remains valid
        assert stats()["activation_tokens"]==1
        ipc("workspace",workspace=0)
        assert stats()["activation_tokens"]==1
        command("activate",1)
        assert windows()[a]["focused"] and windows()[b]["rect"] is None
        assert stats()["activation_tokens"]==0
        # Actual implicit client button grab, not compositor Super-drag.
        ipc("pointer",**point(a))
        ipc("input_sequence",events=[{"action":"button","code":272,"pressed":True}])
        before=counts(0)
        assert before["keye"] and before["ptre"] and before["buttons"],before
        command("token",0);assert stats()["activation_tokens"]==1
        ipc("workspace",workspace=5)
        assert stats()["activation_tokens"]==0
        after=counts(0)
        assert after["keyl"]>before["keyl"] and after["ptrl"]>before["ptrl"],(before,after)
        assert windows()[b]["focused"] and not windows()[a]["focused"]
        ipc("pointer",**point(b))
        ipc("input_sequence",events=[{"action":"button","code":272,"pressed":False},
            {"action":"key","code":30,"pressed":True},{"action":"key","code":30,"pressed":False},
            {"action":"button","code":272,"pressed":True},{"action":"button","code":272,"pressed":False}])
        hidden=counts(0);incoming=counts(1)
        for field in ("keys","motions","buttons","axes"):
            assert hidden[field]==after[field],(field,after,hidden)
        assert incoming["keye"] and incoming["keys"]>=2 and incoming["buttons"]>=2,incoming
        # Returning with a stationary pointer restores logical keyboard
        # focus, not a cross-bank client activation.
        ipc("workspace",workspace=0)
        wait(lambda:windows()[a]["focused"] and not windows()[b]["focused"])
        print("UNIVERSE_FOCUS_LEAVE_NO_HIDDEN_INPUT_AND_ACTIVATION_REVOKED",flush=True)
        p.stdin.write("quit\n");p.stdin.flush();p.wait(timeout=3);assert p.returncode==0
        raise SystemExit(0)
    focus(a);assert stats()["activation_tokens"]==0
    command("token",0);s=stats();assert s["activation_tokens"]==1 and s["activation_expiry_armed"],s
    command("activate",1);wait(lambda:windows()[b]["focused"]);s=stats();assert s["activation_tokens"]==0 and not s["activation_expiry_armed"],s
    print("ACTIVATION_VALID_CONSUMED_CANCELS_TIMER",flush=True)
    focus(a);command("token",0);command("destroy",0);wait(lambda:a not in windows());assert stats()["activation_tokens"]==1
    command("activate",1);s=stats();assert s["activation_tokens"]==0 and not s["activation_expiry_armed"],s
    print("TRANSFER_SURVIVES_SOURCE_CLOSURE_WITHIN_TTL",flush=True)
    a=make(0);focus(a);before=stats();command("burst",0);s=stats();assert s["activation_tokens"]==64 and s["activation_expiry_armed"],s
    command("activate",1);assert windows()[a]["focused"] and stats()["activation_tokens"]==64
    # Last returned token was rejected at cap; protocol still returns done.
    command("destroy",0);wait(lambda:a not in windows());assert stats()["activation_tokens"]==64
    settled=wait(lambda: (v if (v:=stats())["activation_tokens"]==0 and not v["activation_expiry_armed"] else None),8)
    assert settled["activation_expired"]-before["activation_expired"]==64,settled
    wakes=settled["activation_expiry_wakes"];time.sleep(1.2);assert stats()["activation_expiry_wakes"]==wakes
    print("BURST_CAP_EXPIRY_NO_IDLE_TIMER",64,wakes-before["activation_expiry_wakes"],flush=True)
    a=make(0);focus(a);command("token",0)
    wait(lambda:stats()["activation_tokens"]==0,8);command("activate",1);assert windows()[a]["focused"]
    assert not stats()["activation_expiry_armed"]
    print("EXPIRED_TOKEN_CANNOT_STEAL_FOCUS",flush=True)
    p.stdin.write("quit\n");p.stdin.flush();p.wait(timeout=3);assert p.returncode==0
    wait(lambda: not windows());print("ACTIVATION_LEASE_WAYLAND_PASS",flush=True)
finally:
    for p in reversed(processes):
        if p.poll() is None:p.terminate()
    for p in reversed(processes):
        try:p.wait(timeout=3)
        except subprocess.TimeoutExpired:p.kill();p.wait()
