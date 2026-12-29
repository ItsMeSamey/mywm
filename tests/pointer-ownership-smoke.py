"""Private pointer-owner aggregate regression, exact real client wire counters."""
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
    denial=os.getenv("MYWM_POINTER_OWNERSHIP_DENIAL")=="1"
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
        with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as conn:
            conn.settimeout(3);conn.connect(str(ctl))
            conn.sendall(b'{"action":"fixture-button","device":1,"code":272,"pressed":true}\n')
            reply=json.loads(conn.makefile().readline())
        assert reply=={"ok":False,"error":"private keyboard fixture required"},reply
        print("PRIVATE_POINTER_ACTION_DENIED_NORMAL_SESSION",flush=True)
        sys.exit(0)
    a=client();b=client();aid=a[2];bid=b[2]
    def place(id):
        x,y,w,h=windows()[id]["rect"]
        ipc("pointer",x=x+max(1,w//3),y=y+max(1,h//3))
    def edge(dev,code,pressed):
        ipc("fixture-button",device=dev,code=code,pressed=pressed)
    def counters(pair):
        s=command(pair,"status")
        return s[1],s[8:12]
    expected_old=os.getenv("MYWM_POINTER_OWNERSHIP_EXPECT_OLD")=="1"
    failures=[]
    for code in (272,273):
        indices=(0,1) if code==272 else (2,3)
        for released_first in (1,2):
            remaining=3-released_first
            ipc("focus",id=aid);place(aid)
            before_a=counters(a);before_b=counters(b)
            edge(1,code,True);edge(2,code,True)
            after_down=counters(a)
            edge(released_first,code,False)
            after_partial=counters(a)
            # A physical hold remains; moving across windows must not
            # transfer pointer focus or deliver unmatched release to peer.
            place(bid)
            during_peer=counters(b);during_owner=counters(a)
            edge(remaining,code,False)
            after_a=counters(a);after_b=counters(b)
            i,j=indices
            d=lambda old,new:[new[k]-old[k] for k in (i,j)]
            receipt=dict(code=code,first_release=released_first,
                down=d(before_a[1],after_down[1]),partial=d(before_a[1],after_partial[1]),
                owner_focus=during_owner[0],peer_focus=during_peer[0],
                final_owner=d(before_a[1],after_a[1]),final_peer=d(before_b[1],after_b[1]))
            print("POINTER_OWNER",json.dumps(receipt,sort_keys=True),flush=True)
            # Old source loses all same-code holds on first release and
            # forwards duplicate press. Verify both, not arbitrary failure.
            if expected_old:
                ok=(receipt["down"]==[2,0] and receipt["partial"]==[2,1] and
                    receipt["peer_focus"]==0 and receipt["final_peer"]==[0,1])
            else:
                ok=(receipt["down"]==[1,0] and receipt["partial"]==[1,0] and
                    receipt["owner_focus"]==0 and receipt["peer_focus"]!=0 and
                    receipt["final_owner"]==[1,1] and receipt["final_peer"]==[0,0])
            if not ok:failures.append(receipt)
    assert not failures,failures
    print("POINTER_OWNERSHIP_BASELINE_CONFIRMED" if expected_old else "POINTER_OWNERSHIP_REGRESSION_PASS",flush=True)

finally:
    for p in reversed(processes):
        if p.poll() is None:p.terminate()
    for p in reversed(processes):
        try:p.wait(timeout=3)
        except subprocess.TimeoutExpired:p.kill();p.wait()
