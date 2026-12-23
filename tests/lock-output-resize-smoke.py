"""Actual owner-only lock configure during a private nested X11 resize."""
import json, os, pathlib, queue, re, select, socket, subprocess, sys, threading, time
binary,root,xvfb_prefix=map(pathlib.Path,sys.argv[1:4])
for name in ("runtime","home","config","data","cache","state"):
    (root/name).mkdir(mode=0o700,exist_ok=True)
runtime=root/"runtime"
env=dict(os.environ,HOME=str(root/"home"),XDG_RUNTIME_DIR=str(runtime),XDG_CONFIG_HOME=str(root/"config"),
         XDG_DATA_HOME=str(root/"data"),XDG_CACHE_HOME=str(root/"cache"),XDG_STATE_HOME=str(root/"state"),
         LIBGL_ALWAYS_SOFTWARE="1",LP_NUM_THREADS="1",MYWM_PRIVATE_LOCK_FIXTURE="1",
         MYWM_PRIVATE_LOCK_RESIZE_FIXTURE="1",DBUS_SESSION_BUS_ADDRESS=f"unix:path={runtime}/no-session-bus",
         DBUS_SYSTEM_BUS_ADDRESS=f"unix:path={runtime}/no-system-bus",
         __EGL_VENDOR_LIBRARY_FILENAMES="/usr/share/glvnd/egl_vendor.d/50_mesa.json")
for name in ("DISPLAY","WAYLAND_DISPLAY","WAYLAND_SOCKET","XAUTHORITY"):
    env.pop(name,None)
procs=[]
def launch(cmd,e,**kwargs):
    p=subprocess.Popen(cmd,env=e,**kwargs);procs.append(p);return p
def wait(pred,timeout=8):
    deadline=time.monotonic()+timeout
    while time.monotonic()<deadline:
        if value:=pred():return value
        time.sleep(.03)
    raise AssertionError("timeout")
def output_queue(p):
    q=queue.Queue()
    def read():
        for line in p.stdout:q.put(line.strip())
        q.put(None)
    threading.Thread(target=read,daemon=True).start();return q
try:
    r,w=os.pipe()
    xe=dict(env,PATH=f"{xvfb_prefix}/bin:"+env.get("PATH",""),LD_LIBRARY_PATH=str(xvfb_prefix/"lib"))
    server=launch([xvfb_prefix/"bin/Xvfb","-displayfd",str(w),"-screen","0","1280x800x24","-nolisten","tcp","-ac"],xe,
        pass_fds=(w,),stdout=open(root/"xvfb.log","w"),stderr=subprocess.STDOUT)
    os.close(w)
    try:
        assert select.select([r],[],[],8)[0],"private Xvfb did not announce display"
        n=os.read(r,32).strip().decode()
        assert n.isdigit(),n
    finally:os.close(r)
    env["DISPLAY"]=":"+n
    wm=launch([binary],env,stdout=open(root/"wm.log","w"),stderr=subprocess.STDOUT)
    def ready():
        log=(root/"wm.log").read_text(errors="replace")
        m=re.search(r"mywm nested socket: ([^\s]+)",log)
        return m.group(1) if m and (runtime/f"mywm-{m.group(1)}.ctl").is_socket() else None
    display=wait(ready,12)
    ctl=runtime/f"mywm-{display}.ctl"
    def ipc(action,**args):
        with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as s:
            s.settimeout(3);s.connect(str(ctl));s.sendall(json.dumps(dict(action=action,**args)).encode()+b"\n")
            r=json.loads(s.makefile().readline())
        assert r["ok"],r
        return r["result"]
    initial=ipc("outputs")[0]["rect"][2:]
    client=launch([root/"client"],dict(env,WAYLAND_DISPLAY=display),
        stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=open(root/"client.err","w"),text=True,bufsize=1)
    q=output_queue(client);assert q.get(timeout=8)=="READY"
    def command(action):
        client.stdin.write(action+"\n");client.stdin.flush()
        line=q.get(timeout=8);assert line and line.startswith("DONE "+action),line
        return list(map(int,line.split()[2:]))
    command("lock")
    wait(lambda:command("status")[0]==1)
    first=command("surface")
    assert first[2]==1 and first[3:]==initial,(first,initial)
    print("EXTERNAL_LOCK_INITIAL_LOGICAL_SIZE",initial,flush=True)
    count=first[2]
    for target in ((320,200),(24,16),(1,1)):
        actual=list(map(int,subprocess.check_output([root/"resize-x11",*map(str,target)],env=env,text=True,timeout=5).split()))
        assert actual==list(target),(actual,target)
        value=wait(lambda:(v if (v:=command("status"))[3:]==actual and v[2]>count else None),8)
        assert value[2]==count+1,(count,value)
        count=value[2]
        assert ipc("status")["locked"]
        print("EXTERNAL_LOCK_RECONFIGURED_LOGICAL_SIZE",actual,flush=True)
        # Asking X11 for the current size again must not cause another lock
        # configure, whether the parent sends a redundant event or not.
        subprocess.check_call([root/"resize-x11",*map(str,target)],env=env,stdout=subprocess.DEVNULL)
        time.sleep(.08)
        assert command("status")[2]==count
    command("destroy_role")
    command("unlock")
    assert not ipc("status")["locked"]
    print("LOCK_OUTPUT_RESIZE_WAYLAND_PASS",flush=True)
finally:
    for p in reversed(procs):
        if p.poll() is None:p.terminate()
    for p in reversed(procs):
        try:p.wait(timeout=3)
        except subprocess.TimeoutExpired:p.kill();p.wait()
