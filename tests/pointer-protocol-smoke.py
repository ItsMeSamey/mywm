"""Private nested actual relative-pointer and pointer-constraint fixture.
Synthetic motion uses the existing isolated compositor IPC, not physical input.
Gesture globals are bound by each client; no fake touchpad hardware events.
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
    def windows():return {w["id"]:w for w in ipc("windows")}
    def client():
        old=set(windows());p=launch([root/"client"],clientenv,stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=open(root/"client.err","a"),text=True,bufsize=1)
        q=lines(p);get(q,"READY");new=wait(lambda:set(windows())-old);assert len(new)==1,new
        return p,q,new.pop()
    keys="keyboard pointer buttons absolute relative locks unlocks confines unconfines gestures px py dx dy rawx rawy time left_press left_release right_press right_release".split()
    def command(pair,action):
        p,q,_=pair;p.stdin.write(action+"\n");p.stdin.flush();values=get(q,"DONE "+action.split()[0],8)
        assert len(values[2:])==len(keys),values
        return dict(zip(keys,map(int,values[2:])))
    def status(pair):return command(pair,"status")
    def position():
        p=ipc("pointer_position");return p["x"],p["y"]
    def select_bank(bank):
        # Absolute IDs are intentionally stable across enlarged banks:
        # configured count is not the Special-bank offset.
        ipc("workspace",bank=bank,slot=1)
        state=ipc("status")
        assert state["bank"]==bank and state["slot"]==1,state
    def move(x,y):ipc("pointer",x=int(x),y=int(y));return position()
    def center(w):
        x,y,width,height=windows()[w]["rect"]
        return x+width//2,y+height//2
    def focus_at(pair,offset=0):
        ipc("focus",id=pair[2]);x,y=center(pair[2]);move(x+offset,y)
        return wait(lambda:s if (s:=status(pair))["pointer"]==0 and s["keyboard"]==0 else None)
    def changed(pair,name,previous):return wait(lambda:s if (s:=status(pair))[name]>previous else None)
    a=client();b=client();aid=a[2];bid=b[2]
    if os.environ.get("MYWM_TEST_COMPOSITOR_BUTTON_ONLY")=="1":
        # No portal/FUSE or synthetic result injection. Observe real native
        # wl_pointer button events independently from window geometry.
        def key(code,pressed):ipc("key",code=code,pressed=pressed)
        def button(code,pressed):ipc("button",code=code,pressed=pressed)
        fields=("left_press","left_release","right_press","right_release")
        def counts(pair):return tuple(status(pair)[f] for f in fields)
        def both():return counts(a),counts(b)
        def select(bank,slot=1):
            ipc("workspace",bank=bank,slot=slot)
            assert (ipc("status")["bank"],ipc("status")["slot"])==(bank,slot)
        def ordinary(pair,code):
            focus_at(pair);before=counts(pair)
            button(code,True);button(code,False)
            want=list(before);offset=0 if code==272 else 2
            want[offset]+=1;want[offset+1]+=1
            assert counts(pair)==tuple(want),(before,counts(pair))
        def toggle_drawer():
            key(30,True);key(30,False) # Super+A
        def start_move(code=272):
            focus_at(a);key(125,True);button(code,True)
        def end_move(code=272):
            button(code,False);key(125,False)
        ipc("geometry",id=aid,x=80,y=100,width=320,height=220)
        ipc("move_workspace",id=bid,bank="special",slot=1)
        select("special");ipc("geometry",id=bid,x=640,y=100,width=320,height=220)
        select("normal")
        # Real Super+left crossing carries original window and exact
        # cursor offset. Secondary right released after left is still local.
        focus_at(a);start=windows()[aid]["rect"];before=both()
        start_move();x,y=position();move(x+20,y+12)
        key(31,True);key(31,False) # Super+S
        assert ipc("status")["bank"]=="special"
        assert windows()[aid]["bank"]=="special"
        button(273,True)
        x,y=position();move(x+10,y+6)
        want=[start[0]+30,start[1]+18,*start[2:]]
        wait(lambda:windows()[aid]["rect"]==want)
        end_move();button(273,False)
        assert both()==before,(before,both())
        ordinary(b,272);ordinary(b,273)
        print("COMPOSITOR_CROSS_BANK_AND_SECONDARY_RELEASE_PAIR_PASS",flush=True)

        # Non-shortcut switch cancels the compositor drag, not the held
        # physical press. Neither source nor new focus may see its release.
        ipc("move_workspace",id=aid,bank="normal",slot=1)
        select("normal")
        for code in (272,273):
            before=both();start_move(code)
            select("special");focus_at(b);end_move(code)
            assert both()==before,(code,before,both())
            ordinary(b,code);select("normal")
        print("COMPOSITOR_NONCARRY_LEFT_RIGHT_RELEASE_DRAIN_PASS",flush=True)

        # A drawer can open while the button is held. Release while it is
        # open; once it closes, pointer motion must not move the old window.
        before=both();start_move();x,y=position();move(x+20,y+12)
        old=windows()[aid]["rect"]
        toggle_drawer();button(272,False);toggle_drawer();key(125,False)
        x,y=position();move(x+30,y+14);status(a)
        assert windows()[aid]["rect"]==old,(old,windows()[aid])
        assert both()==before,(before,both())
        ordinary(a,272)
        print("COMPOSITOR_MODAL_RELEASE_NO_STALE_MOVE_PASS",flush=True)

        # Exact owner unmaps while held; another actual surface becomes
        # visible before the hardware release. Never leak it to that client.
        ipc("move_workspace",id=bid,bank="normal",slot=1)
        before=both();start_move();command(a,"unmap")
        wait(lambda:not windows().get(aid,{}).get("rect"));focus_at(b);end_move()
        assert both()==before,(before,both())
        ordinary(b,272);ordinary(b,273)
        print("COMPOSITOR_OWNER_UNMAP_RELEASE_AND_NEXT_CLICK_PASS",flush=True)
        print("COMPOSITOR_DRAG_BUTTON_OWNERSHIP_NATIVE_PASS",flush=True)
        sys.exit(0)
    s=focus_at(a);assert s["gestures"]==0,s
    pos=position();move(pos[0]+9,pos[1]+5)
    r=changed(a,"relative",s["relative"])
    assert r["absolute"]>s["absolute"] and (r["dx"],r["dy"],r["rawx"],r["rawy"])==(9*256,5*256,9*256,5*256) and r["time"]>0,r
    print("RELATIVE_RAW_DELTAS_AND_FOCUS",flush=True)

    l=command(a,"lock");assert l["locks"]==r["locks"]+1,l
    pos=position();move(pos[0]+13,pos[1]+7);r=changed(a,"relative",l["relative"])
    assert position()==pos and r["absolute"]==l["absolute"] and (r["dx"],r["dy"],r["rawx"],r["rawy"])==(13*256,7*256,13*256,7*256) and r["time"]>=l["time"],r
    ipc("button",code=272,pressed=True);move(pos[0]+17,pos[1]-8);ipc("button",code=272,pressed=False)
    r2=changed(a,"relative",r["relative"])
    assert position()==pos and r2["locks"]==l["locks"] and r2["unlocks"]==l["unlocks"] and r2["buttons"]==l["buttons"]+1,r2
    print("LOCKED_RELATIVE_MOTION_AND_IMPLICIT_CLICK_GRAB",flush=True)

    ipc("focus",id=bid);u=changed(a,"unlocks",l["unlocks"]);assert u["unlocks"]==l["unlocks"]+1,u
    b0=focus_at(b);a0=status(a);bx,by=position();move(bx-8,by+4);b1=changed(b,"relative",b0["relative"])
    assert status(a)["relative"]==a0["relative"] and (b1["dx"],b1["dy"])==(-8*256,4*256),b1
    l2=focus_at(a);l2=changed(a,"locks",l["locks"]);assert l2["locks"]==l["locks"]+1,l2
    select_bank("special")
    u2=changed(a,"unlocks",u["unlocks"]);assert u2["unlocks"]==u["unlocks"]+1,u2
    hx,hy=position();move(hx+5,hy+5);assert status(a)["relative"]==u2["relative"]
    select_bank("normal");focus_at(a);l3=changed(a,"locks",l2["locks"])
    assert l3["locks"]==l2["locks"]+1,l3;command(a,"clear")
    print("PERSISTENT_LOCK_FOCUS_AND_BANK_LIFETIME",flush=True)

    s=focus_at(a);x,y=position();c=command(a,"confine 0 15");assert c["confines"]==s["confines"]+1,c
    nx,ny=move(x+100,y);assert x+15<=nx<x+16.1 and abs(ny-y)<0.1,(x,y,nx,ny)
    c=changed(a,"relative",c["relative"]);assert c["dx"]==100*256 and c["rawx"]==100*256,c
    # Double-buffered region update outside the current pointer forces a
    # release; a later movement into the replacement region reactivates.
    u=command(a,"region 60 10");assert u["unconfines"]==c["unconfines"]+1,u
    move(nx+60,ny);c2=changed(a,"confines",c["confines"]);assert c2["confines"]==c["confines"]+1,c2
    command(a,"clear");print("CONFINEMENT_REGION_COMMIT_AND_REENTRY",flush=True)

    s=focus_at(a);x,y=position();q=command(a,"lock 60 8");assert q["locks"]==s["locks"] and q["unlocks"]==s["unlocks"],q
    focus_at(b);left=status(a);assert left["unlocks"]==q["unlocks"],left
    focus_at(a);move(x+60,y);one=changed(a,"locks",q["locks"]);assert one["locks"]==q["locks"]+1,one
    select_bank("special");released=changed(a,"unlocks",one["unlocks"])
    select_bank("normal");focus_at(a);move(x+60,y);old=status(a)
    assert old["locks"]==one["locks"] and old["unlocks"]==released["unlocks"],old
    command(a,"clear");print("INACTIVE_ONESHOT_SURVIVES_LEAVE_BUT_NOT_ACTIVE_RELEASE",flush=True)

    s=focus_at(a);l=command(a,"lock");assert l["locks"]==s["locks"]+1,l
    u=command(a,"unmap");assert u["unlocks"]==l["unlocks"]+1,u
    b0=focus_at(b);a0=status(a);bx,by=position();move(bx+6,by-4);changed(b,"relative",b0["relative"]);assert status(a)["relative"]==a0["relative"]
    l=command(b,"lock");assert l["locks"]==b0["locks"]+1,l
    ipc("lock");u=changed(b,"unlocks",l["unlocks"]);assert u["pointer"]==-1 and ipc("status")["locked"],u
    assert status(a)["gestures"]==0 and status(b)["gestures"]==0
    print("NULL_UNMAP_AND_SESSION_LOCK_RELEASE",flush=True)
    print("POINTER_PROTOCOL_WAYLAND_PASS (gesture globals bound, no gesture hardware)",flush=True)
finally:
    for p in reversed(processes):
        if p.poll() is None:p.terminate()
    for p in reversed(processes):
        try:p.wait(timeout=3)
        except subprocess.TimeoutExpired:p.kill();p.wait()
