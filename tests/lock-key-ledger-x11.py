"""Ordinary WM118, fresh private Xvfb, real lock client and Qt wire receipts."""
import ctypes as C
import hashlib
import json
import os
from pathlib import Path
import re
import select
import socket
import stat
import struct
import subprocess
import sys
import time
from private_headless import require_isolation, wait_for, recv_bounded

root = Path(sys.argv[1]).resolve(strict=True)
mode, expected = sys.argv[2:4]
assert mode in ("on-active", "on-hidden", "off-active", "on-active-held", "off-active-held",
                "on-credential-held", "off-credential-held")
assert expected in ("baseline", "corrected")
isolated = mode.startswith("on-")
hidden = mode == "on-hidden"
hold_original = mode.endswith("active-held")
hold_credential = mode.endswith("credential-held")
assert expected == "corrected" or not (hold_original or hold_credential)
require_isolation(root, os.environ["MYWM_TEST_PARENT_MNT_NS"], os.environ["MYWM_TEST_PARENT_PID_NS"])
assert os.readlink("/proc/self/ns/net") != os.environ["MYWM_TEST_PARENT_NET_NS"]
assert not any(root.iterdir())
for name in ("runtime", "home", "config", "cache", "state", "data", "tmp"):
    (root/name).mkdir(mode=0o700)
config = root/"config"/"mywm"
config.mkdir(mode=0o700)
(config/"focus.conf").write_text("retain_workspace_focus = "+str(isolated).lower()+"\n")
runtime=root/"runtime"
env=dict(PATH="/usr/bin", LC_ALL="C", HOME=str(root/"home"),
         XDG_RUNTIME_DIR=str(runtime), XDG_CONFIG_HOME=str(root/"config"),
         XDG_DATA_HOME=str(root/"data"), XDG_CACHE_HOME=str(root/"cache"),
         XDG_STATE_HOME=str(root/"state"), TMPDIR=str(root/"tmp"),
         DBUS_SESSION_BUS_ADDRESS="unix:path=/run/no-session",
         DBUS_SYSTEM_BUS_ADDRESS="unix:path=/run/no-system",
         LIBGL_ALWAYS_SOFTWARE="1", LP_NUM_THREADS="1",
         QT_QPA_PLATFORM="wayland", QT_WAYLAND_DISABLE_WINDOWDECORATION="1",
         __EGL_VENDOR_LIBRARY_FILENAMES="/usr/share/glvnd/egl_vendor.d/50_mesa.json")
procs=[]
def launch(args, tag, extra=None, command_pipe=False, pass_fds=()):
    path=root/(tag+".log")
    with path.open("xb") as f:
        p=subprocess.Popen(args,env=dict(env,**(extra or {})),stdin=subprocess.PIPE if command_pipe else subprocess.DEVNULL,
                           stdout=f,stderr=subprocess.STDOUT,pass_fds=pass_fds)
    procs.append((tag,p))
    return p
def log(tag):
    path=root/(tag+".log")
    assert path.stat().st_size<=16*1024*1024
    return path.read_text(errors="replace")
def wire(tag):
    result=[]
    for line in log(tag).splitlines():
        m=re.search(r"(?<!-> )wl_keyboard[#@]\d+\.(enter|leave|key|modifiers)\((.*)\)",line)
        if not m: continue
        typ,args=m.groups()
        if typ in ("key","modifiers"):
            result.append((typ,tuple(map(int,args.split(", ")))))
        else: result.append((typ,args))
    return result
def keys(events):
    return [(args[2],args[3]) for kind,args in events if kind=="key"]
def mask(events):
    return next((args[1:] for kind,args in reversed(events) if kind=="modifiers"),None)
def enters(events):
    return sum(kind=="enter" for kind,_ in events)
def leaves(events):
    return sum(kind=="leave" for kind,_ in events)
def wait_mask(tag, pred, where):
    return wait_for(lambda: (vals if (vals:=mask(wire(tag))) is not None and pred(vals) else None),where)
def command(p, action):
    old=log("locker").count("DONE "+action+" ")
    p.stdin.write((action+"\n").encode());p.stdin.flush()
    def ready():
        if p.poll() is not None: raise RuntimeError(("locker exit",p.returncode))
        rows=re.findall(r"^DONE "+re.escape(action)+r" (.*)$",log("locker"),re.M)
        return [int(i) for i in rows[-1].split()] if len(rows)>old else None
    return wait_for(ready,"real locker protocol "+action)
def ipc(action, **fields):
    st=ctl.lstat()
    assert stat.S_ISSOCK(st.st_mode) and st.st_uid==os.getuid()
    with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as s:
        s.settimeout(4);s.connect(str(ctl))
        pid,uid,gid=struct.unpack("3i",s.getsockopt(socket.SOL_SOCKET,socket.SO_PEERCRED,12))
        assert pid==wm.pid and uid==os.getuid(),(pid,wm.pid,uid)
        s.sendall(json.dumps(dict(action=action,**fields)).encode()+b"\n")
        r=json.loads(recv_bounded(s,deadline=time.monotonic()+4,newline=True))
        assert r["ok"],r
        return r["result"]
def windows():
    return {w["id"]:w for w in ipc("windows")}
def app(tag):
    old=set(windows())
    launch(["/inputs/qt-keys"],tag,dict(WAYLAND_DISPLAY=display,WAYLAND_DEBUG="client"))
    def mapped():
        added=set(windows())-old
        return next(iter(added)) if len(added)==1 else None
    ident=wait_for(mapped,tag+" mapped")
    ipc("focus",id=ident)
    wait_for(lambda:windows()[ident]["focused"],tag+" focused")
    wait_mask(tag,lambda m:m[0]==0,tag+" initial zero depressed")
    return ident

# Every key event is an XTest edge on our newly started parent X server.
# Never invoke ordinary IPC key when locked; never mix device identities.
x=C.CDLL("libX11.so.6");xt=C.CDLL("libXtst.so.6")
V=C.c_void_p;U=C.c_ulong;I=C.c_int;P=C.POINTER
def bind(lib,name,result,args):
    f=getattr(lib,name);f.restype=result;f.argtypes=args;return f
xd=None
held=set()
def key(sym,down):
    code=bind(x,"XKeysymToKeycode",C.c_ubyte,[V,U])(xd,
           bind(x,"XStringToKeysym",U,[C.c_char_p])(sym.encode()))
    assert code, sym
    assert (sym not in held) if down else (sym in held), (sym,down,held)
    assert bind(xt,"XTestFakeKeyEvent",I,[V,C.c_uint,I,U])(xd,code,int(down),0)
    (held.add if down else held.remove)(sym)
    bind(x,"XSync",I,[V,I])(xd,0)
def tap(sym):
    key(sym,True);key(sym,False)
def switch(bank):
    key("Super_L",True);tap("s");key("Super_L",False)
    wait_for(lambda:ipc("status")["bank"]==bank,"bank "+bank)
try:
    rd,wr=os.pipe()
    try:
        xvfb=launch(["/inputs/Xvfb","-displayfd",str(wr),"-screen","0","1280x800x24","-nolisten","tcp","-noreset","-ac"],
                    "xvfb",pass_fds=(wr,))
    finally: os.close(wr)
    try:
        assert select.select([rd],[],[],8)[0], "private Xvfb did not announce display"
        number=os.read(rd,32).decode().strip();assert number.isdigit(),number
    finally: os.close(rd)
    outer=":"+number
    sock=Path("/tmp/.X11-unix")/("X"+number)
    wait_for(lambda:sock.exists() and stat.S_ISSOCK(sock.lstat().st_mode),"private X11 socket")
    wm=launch(["/inputs/mywm"],"wm",dict(DISPLAY=outer))
    def ready():
        if wm.poll() is not None: raise RuntimeError(("WM exited",wm.returncode))
        m=re.search(r"mywm nested socket: ([^\s]+)",log("wm"))
        return m.group(1) if m and (runtime/f"mywm-{m.group(1)}.ctl").is_socket() else None
    display=wait_for(ready,"nested WM readiness")
    assert re.fullmatch(r"[A-Za-z0-9_.-]+",display)
    ctl=runtime/f"mywm-{display}.ctl"
    assert not (runtime/f"mywm-{display}.stats").exists()
    assert ipc("status")["retain_workspace_focus"] is isolated
    xd=bind(x,"XOpenDisplay",V,[C.c_char_p])(outer.encode());assert xd
    xr=bind(x,"XDefaultRootWindow",U,[V])(xd)
    def parent_window():
        rr=U();parent=U();children=P(U)();n=C.c_uint()
        q=bind(x,"XQueryTree",I,[V,U,P(U),P(U),P(P(U)),P(C.c_uint)])
        assert q(xd,xr,C.byref(rr),C.byref(parent),C.byref(children),C.byref(n))
        try:
            candidates=[]
            geometry=bind(x,"XGetGeometry",I,[V,U,P(U),P(I),P(I),P(C.c_uint),P(C.c_uint),P(C.c_uint),P(C.c_uint)])
            for w in list(children[:n.value]):
                px=I();py=I();width=C.c_uint();height=C.c_uint();border=C.c_uint();depth=C.c_uint()
                if geometry(xd,w,C.byref(rr),C.byref(px),C.byref(py),C.byref(width),C.byref(height),C.byref(border),C.byref(depth)):
                    if width.value*height.value>=640*400: candidates.append(w)
            assert len(candidates)<=1,candidates
            return candidates[0] if candidates else None
        finally:
            if children: bind(x,"XFree",I,[V])(children)
    w=wait_for(parent_window,"sole private MyWM X11 parent window")
    bind(x,"XRaiseWindow",I,[V,U])(xd,w)
    bind(x,"XSetInputFocus",I,[V,U,I,U])(xd,w,1,0)
    bind(x,"XSync",I,[V,I])(xd,0)
    actual=U();revert=I()
    bind(x,"XGetInputFocus",I,[V,P(U),P(I)])(xd,C.byref(actual),C.byref(revert));assert actual.value==w
    normal=app("normal")
    locker=launch(["/inputs/locker"],"locker",dict(WAYLAND_DISPLAY=display,WAYLAND_DEBUG="client",MYWM_PRIVATE_LOCK_FIXTURE="1"),True)
    wait_for(lambda:"READY" in log("locker").splitlines(),"locker ready")
    before=wire("normal");initial=mask(before)
    mod_sym,mod_code=("Control_L",29) if hidden else ("Shift_L",42)
    key(mod_sym,True)
    pressed=wait_mask("normal",lambda m:m[0]!=0,"initial modifier depressed")
    assert keys(wire("normal")[len(before):])==[(mod_code,1)]
    special=None
    if hidden:
        switch("special")
        assert windows()[normal]["bank"]=="normal"
        assert leaves(wire("normal"))==leaves(before)
        special=app("special")
        assert not any(k[0]==mod_code for k in keys(wire("special")))
    lock_boundary=wire("normal")
    special_boundary=wire("special") if hidden else []
    command(locker,"take-lock")
    wait_for(lambda:command(locker,"lock-status")[:2]==[1,1],"valid real lock accepted/configured")
    assert ipc("status")["locked"]
    # F12 causes actual focused lock-surface key routing; held modifier is
    # deliberately kept until lock has consumed this separate input.
    tap("F12")
    wait_for(lambda:command(locker,"lock-status")==[1,1,1],"real lock keyboard focus")
    wait_for(lambda:leaves(wire("normal"))>leaves(lock_boundary),"normal actual lock leave")
    if hidden: wait_for(lambda:leaves(wire("special"))>0,"special actual lock leave")
    locked_normal=wire("normal");locked_special=wire("special") if hidden else []
    assert keys(locked_normal)==keys(lock_boundary),"lock acquisition leaked ordinary key"
    if hidden: assert keys(locked_special)==keys(special_boundary),"lock acquisition leaked Special key"
    if not hold_original: key(mod_sym,False)
    tap("a")
    wait_for(lambda:keys(wire("locker"))[-2:]==[(30,1),(30,0)],"lock real A pair")
    # While a physical modifier remains down, only the legacy shared XKB
    # may retain its mask. The separate credential owner never got its press.
    locked_mask=wait_mask("locker",lambda m:bool(m[0])==(hold_original and not isolated),
                          "lock mask matches actual admitted stream")
    lock_keys=keys(wire("locker"))
    assert lock_keys==[(88,1),(88,0),(30,1),(30,0)],lock_keys
    assert keys(wire("normal"))==keys(locked_normal)
    if hidden: assert keys(wire("special"))==keys(locked_special)
    if hold_credential:
        # A different genuine modifier press is now owned by the lock.
        key(mod_sym,True)
        wait_mask("locker",lambda m:m[0]!=0,"credential modifier depressed")
        wait_for(lambda:keys(wire("locker"))==lock_keys+[(mod_code,1)],"exact credential held press")
    lock_keys_before_unlock=keys(wire("locker"))
    command(locker,"drop-lock")
    wait_for(lambda:not ipc("status")["locked"],"valid lock owner unlocked")
    if hidden: switch("normal")
    # Explicit app focus after real unlock (ordinary IPC allowed again).
    ipc("focus",id=normal)
    wait_for(lambda:windows()[normal]["focused"],"normal restored")
    wait_for(lambda:enters(wire("normal"))>enters(locked_normal),"fresh actual Qt enter")
    def fresh_mask():
        events=wire("normal")
        at=max((i for i,event in enumerate(events) if event[0]=="enter"),default=-1)
        return mask(events[at+1:]) if at>=len(locked_normal) else None
    restored=wait_for(fresh_mask,"fresh enter modifier state")
    assert bool(restored[0]) == (not isolated and (hold_original or hold_credential)) or (
        expected=="baseline" and isolated and bool(restored[0])), ("restored mask",restored)
    before_release=wire("normal")
    if hold_original or hold_credential:
        key(mod_sym,False)
        # No orphan key-up goes to the ordinary editor or retired lock.
        if not isolated: wait_mask("normal",lambda m:m[0]==0,"legacy true release cleared mask")
        else: assert mask(wire("normal"))[0]==0
        assert keys(wire("normal"))==keys(before_release),"orphan key-up at restored editor"
        assert keys(wire("locker"))==lock_keys_before_unlock,"orphan key-up at retired locker"
    before_fresh=wire("normal")
    # Recovery oracle: first fresh A has exactly one actual press/release.
    repeats_before=log("normal").count("A_DOWN 1")
    key("a",True)
    wait_for(lambda:log("normal").count("A_DOWN 1")>repeats_before,"native Qt repeat while held")
    key("a",False)
    wait_for(lambda:keys(wire("normal")[len(before_fresh):])==[(30,1),(30,0)],"fresh A exact pair")
    wait_for(lambda:log("normal").count("A_UP 0")>=1,"actual Qt non-repeat release")
    prior=log("normal").count("A_DOWN 1")
    time.sleep(2)
    assert log("normal").count("A_DOWN 1")==prior,"post-release native repeats"
    after=mask(wire("normal"))
    # Check the complete final wire logs after the actual fresh key pair
    # and 2s settling interval, not just the immediate post-release poll.
    assert keys(wire("normal")[len(locked_normal):])==[(30,1),(30,0)],"late orphan or auth key on editor"
    assert keys(wire("locker"))==lock_keys_before_unlock,"late key on retired credential owner"
    assert not held
    want_stale=expected=="baseline" and isolated
    receipt=dict(mode=mode,expectation=expected,initial=initial,pressed=pressed,lock=locked_mask,
                 hold_original=hold_original,hold_credential=hold_credential,
                 locker_keys_before_unlock=lock_keys_before_unlock,
                 locker_keys_final=keys(wire("locker")),
                 restored=restored,after_fresh=after,locker_keys=lock_keys,
                 normal_post_lock_keys=keys(wire("normal")[len(locked_normal):]),
                 special_keys=keys(wire("special")) if hidden else [],
                 normal_leave=leaves(wire("normal")),normal_enter=enters(wire("normal")),
                 repeats_after_release=0)
    print(json.dumps(receipt,sort_keys=True),flush=True)
    (root/"receipt.json").write_text(json.dumps(receipt,sort_keys=True)+"\n")
    assert bool(restored[0])==(want_stale or (not isolated and (hold_original or hold_credential))) and bool(after[0])==want_stale,("stale-mask oracle",receipt)
    print("LOCK_LOGICAL_MASK_"+("BASELINE_REPRODUCED" if want_stale else "CLEAR")+" "+mode,flush=True)
finally:
    if xd:
        for sym in list(held):
            try:key(sym,False)
            except Exception:pass
        bind(x,"XCloseDisplay",I,[V])(xd)
    for tag,p in reversed(procs):
        if p.stdin:p.stdin.close()
        if p.poll() is None:p.terminate()
    for tag,p in reversed(procs):
        try:p.wait(timeout=3)
        except subprocess.TimeoutExpired:p.kill();p.wait(timeout=3)
