"""Private Wayland external-session-lock ownership, rejected request, and recovery fixture."""
import json, os, pathlib, queue, re, shutil, socket, struct, subprocess, sys, threading, time, zlib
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
         MYWM_PRIVATE_LOCK_FIXTURE="1",DBUS_SESSION_BUS_ADDRESS=f"unix:path={runtime}/no-session-bus",DBUS_SYSTEM_BUS_ADDRESS=f"unix:path={runtime}/no-system-bus",LIBGL_ALWAYS_SOFTWARE="1",LP_NUM_THREADS="1",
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

    def client():
        p=launch([root/"client"],clientenv,stdin=subprocess.PIPE,stdout=subprocess.PIPE,
                 stderr=open(root/"client.err","a"),text=True,bufsize=1)
        q=lines(p);get(q,"READY");return p,q
    def command(pair,action):
        p,q=pair;p.stdin.write(action+"\n");p.stdin.flush()
        values=get(q,"DONE "+action,8);return list(map(int,values[2:]))
    a=client()
    if os.environ.get("MYWM_LOCK_TEST_PENDING")=="1":
        # Both requests are flushed together, before a protected-frame
        # confirmation, so a pending accepted owner is retired deterministically.
        command(a,"pending_destroy")
        assert ipc("status")["locked"]
        print("PENDING_OWNER_DESTROY_STAYS_LOCKED",flush=True)
        sys.exit(0)
    command(a,"lock")
    wait(lambda:command(a,"status")[0]==1)
    assert ipc("status")["locked"]
    if os.environ.get("MYWM_LOCK_TEST_BASELINE_INVALID")=="1":
        b=client();command(b,"lock")
        wait(lambda:command(b,"status")[1]==1)
        bp,bq=b;bp.stdin.write("unlock\n");bp.stdin.flush()
        assert bp.wait(timeout=8)!=0
        # A vulnerable server's error callback still executes unlock.
        assert not ipc("status")["locked"],"baseline did not reproduce invalid unlock"
        print("BASELINE_REJECTED_OBJECT_UNLOCKED_ACCEPTED_SESSION",flush=True)
        sys.exit(0)
    same=command(a,"same_pipeline")
    assert same[3:]==[0,1,0],same
    command(a,"same_destroy")
    assert ipc("status")["locked"]
    print("REJECTED_SAME_CLIENT_OBJECT_CANNOT_ASSIGN",flush=True)
    # A second independent client pipelines a surface before seeing finished.
    # It must not configure or display it, nor poison the accepted owner's slots.
    b=client();rejected=command(b,"pipeline")
    assert rejected[:3]==[0,1,0],rejected
    bp,bq=b;bp.stdin.write("unlock\n");bp.stdin.flush()
    assert bp.wait(timeout=8)!=0
    assert ipc("status")["locked"],"rejected object incorrectly unlocked accepted owner"
    print("REJECTED_OWNER_CANNOT_ASSIGN_OR_UNLOCK",flush=True)
    assert command(a,"surface")[2]==1
    # Destroy the role without destroying its backing wl_surface. Recreate a
    # different surface on the same output under the same accepted lock.
    assert command(a,"destroy_role")[2]==1
    assert command(a,"surface")[2]==2
    print("ACCEPTED_OWNER_CAN_REPLACE_RETIRED_SURFACE",flush=True)
    command(a,"destroy_role")
    command(a,"unlock")
    wait(lambda:not ipc("status")["locked"])
    print("VALID_OWNER_UNLOCK",flush=True)
    # Reacquire on the same connection and disconnect without unlock. Do
    # not attempt PAM or use any real credentials; recovery remains locked.
    command(a,"lock")
    wait(lambda:command(a,"status")[0]==1)
    assert ipc("status")["locked"]
    ap,aq=a
    if os.environ.get("MYWM_LOCK_TEST_DISCONNECT")=="1":
        ap.stdin.write("exit\n");ap.stdin.flush();assert ap.wait(timeout=8)==0
    else:
        same=command(a,"same_pipeline");assert same[3:]==[0,1,0],same
        # Invalid request by a rejected object on the accepted connection
        # disconnects that client. Recovery must still be locked.
        ap.stdin.write("same_unlock\n");ap.stdin.flush();assert ap.wait(timeout=8)!=0
    assert ipc("status")["locked"]
    print("OWNER_DISCONNECT_STAYS_LOCKED",flush=True)
    print("SESSION_LOCK_OWNER_WAYLAND_PASS",flush=True)
finally:
    for p in reversed(processes):
        if p.poll() is None:p.terminate()
    for p in reversed(processes):
        try:p.wait(timeout=3)
        except subprocess.TimeoutExpired:p.kill();p.wait()
