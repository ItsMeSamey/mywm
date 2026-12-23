"""Private system theme atomic replacement, portal and actual UI pixel fixture."""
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
         MYWM_PRIVATE_TEST_BUS="1",DBUS_SYSTEM_BUS_ADDRESS=f"unix:path={runtime}/no-system-bus",LIBGL_ALWAYS_SOFTWARE="1",LP_NUM_THREADS="1",
         __EGL_VENDOR_LIBRARY_FILENAMES="/usr/share/glvnd/egl_vendor.d/50_mesa.json")
env.pop("DISPLAY",None);env.pop("WAYLAND_DISPLAY",None);env.pop("WAYLAND_SOCKET",None)
assert env.get("DBUS_SESSION_BUS_ADDRESS","").startswith("unix:"),"private DBus session required"
env["QT_QPA_PLATFORM"]="wayland"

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
config=root/"config/kdeglobals"
def theme(window,fg,accent):
    rgb=lambda values:",".join(map(str,values))
    return f"""[General]
ColorScheme=Fixture
[Colors:Window]
BackgroundNormal={rgb(window)}
ForegroundNormal={rgb(fg)}
ForegroundInactive=122,123,124
[Colors:View]
BackgroundNormal={rgb(window)}
BackgroundAlternate={rgb(window)}
[Colors:Button]
BackgroundNormal={rgb(window)}
[Colors:Selection]
BackgroundNormal={rgb(accent)}
ForegroundNormal=255,255,255
"""
dark=(16,38,66);light=(230,231,232)
dark_accent=(11,120,201);light_accent=(201,112,11)
config.write_text(theme(dark,(245,246,247),dark_accent))
try:
    we=dict(env)
    if weston_prefix:
        we.update(LD_LIBRARY_PATH=f"{base}/lib:{base}/lib/weston",
            WESTON_MODULE_MAP=f"headless-backend.so={backend};pixman-renderer.so={modules}/pixman-renderer.so;kiosk-shell.so={base}/lib/weston/kiosk-shell.so")
    weston=launch([weston_bin,"--backend=headless","--renderer=pixman","--shell=kiosk","--socket=transient-parent","--width=1280","--height=720","--no-config","--idle-time=0",f"--log={root}/weston.log"],we,stdout=open(root/"weston-start.log","w"),stderr=subprocess.STDOUT)
    wait(lambda:(runtime/"transient-parent").is_socket())
    wm=launch([binary,"--with-portal","--preview-settings"],dict(env,WAYLAND_DISPLAY="transient-parent"),stdout=open(root/"wm.log","w"),stderr=subprocess.STDOUT)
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


    def png_rgb(path,x,y):
        data=path.read_bytes();assert data[:8]==b"\x89PNG\r\n\x1a\n"
        off=8;compressed=bytearray()
        while off+12<=len(data):
            n=struct.unpack_from(">I",data,off)[0];tag=data[off+4:off+8];payload=data[off+8:off+8+n];off+=n+12
            if tag==b"IHDR":
                width,height,bits,color,_,_,interlace=struct.unpack(">IIBBBBB",payload)
                assert bits==8 and color in (2,6) and not interlace and 0<=x<width and 0<=y<height
            elif tag==b"IDAT":compressed.extend(payload)
            elif tag==b"IEND":break
        components=3 if color==2 else 4
        stride=width*components;raw=zlib.decompress(compressed);prev=bytearray(stride)
        def paeth(a,b,c):
            p=a+b-c;pa,pb,pc=abs(p-a),abs(p-b),abs(p-c)
            return a if pa<=pb and pa<=pc else b if pb<=pc else c
        for row in range(y+1):
            i=row*(stride+1);kind=raw[i];cur=bytearray(raw[i+1:i+1+stride])
            assert kind<=4
            if kind:
                for j in range(stride):
                    a=cur[j-components] if j>=components else 0;b=prev[j];c=prev[j-components] if j>=components else 0
                    delta=a if kind==1 else b if kind==2 else (a+b)//2 if kind==3 else paeth(a,b,c)
                    cur[j]=(cur[j]+delta)&255
            prev=cur
        return list(prev[x*components:x*components+3])

    def portal(key):
        return subprocess.check_output(["gdbus","call","--session","--dest","org.freedesktop.impl.portal.desktop.mywm",
            "--object-path","/org/freedesktop/portal/desktop",
            "--method","org.freedesktop.impl.portal.Settings.Read","org.freedesktop.appearance",key],
            env=env,text=True,timeout=3)
    assert "uint32 1" in portal("color-scheme")
    # Monitor actual Settings signal; no external portal broker is needed.
    monitor=launch(["stdbuf","-oL","gdbus","monitor","--session","--dest","org.freedesktop.impl.portal.desktop.mywm",
        "--object-path","/org/freedesktop/portal/desktop"],env,stdout=open(root/"theme-signals.log","w"),stderr=subprocess.STDOUT)
    wait(lambda:"Monitoring signals" in (root/"theme-signals.log").read_text(errors="replace"))
    def shot():
        ticket=ipc("screenshot")["capture_id"]
        path=pathlib.Path(wait(lambda:ipc("screenshot_result",capture_id=ticket).get("path"))).resolve()
        assert path.is_relative_to(root.resolve()),path
        x,y,w,h=ipc("outputs")[0]["rect"]
        return png_rgb(path,2,h-2)
    first=shot()
    assert all(abs(a-b)<=2 for a,b in zip(first,dark)),(first,dark)
    print("ACTUAL_DARK_THEME_PIXEL",first,flush=True)
    tmp=config.with_suffix(".new")
    tmp.write_text(theme(light,(20,21,22),light_accent));os.replace(tmp,config)
    wait(lambda:"uint32 2" in portal("color-scheme"))
    def signals():
        return [line for line in (root/"theme-signals.log").read_text(errors="replace").splitlines() if "SettingChanged" in line]
    wait(lambda:len(signals())>=2)
    assert any("color-scheme" in line for line in signals())
    assert any("accent-color" in line for line in signals())
    time.sleep(.3)
    second=shot()
    assert all(abs(a-b)<=2 for a,b in zip(second,light)),(second,light)
    print("ACTUAL_LIGHT_THEME_PIXEL_AFTER_ATOMIC_REPLACE",second,flush=True)
    before=len(signals())
    tmp.write_text(config.read_text());os.replace(tmp,config)
    time.sleep(.25)
    assert len(signals())==before,signals()
    assert "uint32 2" in portal("color-scheme")
    print("THEME_NOOP_REWRITE_NO_SIGNAL",before,flush=True)
    print("SYSTEM_THEME_WAYLAND_PASS",flush=True)
finally:
    for p in reversed(processes):
        if p.poll() is None:p.terminate()
    for p in reversed(processes):
        try:p.wait(timeout=3)
        except subprocess.TimeoutExpired:p.kill();p.wait()
