"""Private Wayland nested popup role destruction, ownership and lock fixture."""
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
configured_focus=os.getenv("MYWM_TEST_FOCUS_CONFIG")
assert configured_focus in (None,"0","1")
if configured_focus is not None:
    config=root/"config"/"mywm";config.mkdir(mode=0o700)
    (config/"focus.conf").write_text(f"retain_workspace_focus = {'true' if configured_focus=='1' else 'false'}\n")
try:
    we=dict(env)
    if weston_prefix:
        we.update(LD_LIBRARY_PATH=f"{base}/lib:{base}/lib/weston",
            WESTON_MODULE_MAP=f"headless-backend.so={backend};pixman-renderer.so={modules}/pixman-renderer.so;kiosk-shell.so={base}/lib/weston/kiosk-shell.so")
    weston=launch([weston_bin,"--backend=headless","--renderer=pixman","--shell=kiosk","--socket=transient-parent","--width=1280","--height=720","--no-config","--idle-time=0",f"--log={root}/weston.log"],we,stdout=open(root/"weston-start.log","w"),stderr=subprocess.STDOUT)
    wait(lambda:(runtime/"transient-parent").is_socket())
    wm=launch([binary,*(["--test-isolated-domains"] if configured_focus is None and os.environ.get("MYWM_POPUP_TEST_DOMAINS")=="1" else [])],dict(env,WAYLAND_DISPLAY="transient-parent"),stdout=open(root/"wm.log","w"),stderr=subprocess.STDOUT)
    def ctl_ready():
        log=(root/"wm.log").read_text(errors="replace")
        m=re.search(r"mywm nested socket: ([^\s]+)",log)
        return m.group(1) if m and (runtime/f"mywm-{m.group(1)}.ctl").is_socket() else None
    display=wait(ctl_ready,12);clientenv=dict(env,WAYLAND_DISPLAY=display)
    ctl=runtime/f"mywm-{display}.ctl"
    replaced_queued_hit=os.environ.get("MYWM_POPUP_TEST_REPLACED_QUEUED_HIT")=="1"
    wire_focus_receipts=replaced_queued_hit or os.environ.get("MYWM_POPUP_TEST_DOMAINS")=="1"
    # The already qualified raw C client implements this flag solely to
    # print actual wl_keyboard enter/leave counts. Set it only in the
    # clients' environment, not in the compositor/Python scenario flags.
    if replaced_queued_hit:clientenv["MYWM_POPUP_TEST_DOMAINS"]="1"
    def ipc_reply(action,**args):
        with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as s:
            s.settimeout(3);s.connect(str(ctl));s.sendall(json.dumps(dict(action=action,**args)).encode()+b"\n")
            reply=json.loads(s.makefile().readline())
        return reply
    def ipc(action,**args):
        reply=ipc_reply(action,**args)
        assert reply["ok"],reply
        return reply["result"]
    def windows():return {w["id"]:w for w in ipc("windows")}
    def client():
        old=set(windows());p=launch([root/"client"],clientenv,stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=open(root/"client.err","a"),text=True,bufsize=1)
        q=lines(p);get(q,"READY");new=wait(lambda:set(windows())-old);assert len(new)==1,new
        return p,q,new.pop()
    def command(pair,action):
        p,q,_=pair;p.stdin.write(action+"\n");p.stdin.flush();values=get(q,"DONE "+action.split()[0],8);result=list(map(int,values[2:]))
        if wire_focus_receipts:
            focus_wire=get(q,"FOCUS_WIRE")[1:];assert len(focus_wire)==2,focus_wire
            result.extend(map(int,focus_wire))
        return result
    def click(w,pressed,code=272):
        x,y,a,b=windows()[w]["rect"]
        ipc("pointer",x=x+max(1,a//3),y=y+max(1,b//3));ipc("button",code=code,pressed=pressed)
    def release():ipc("button",code=272,pressed=False)
    if os.environ.get("MYWM_WINDOW_CONTROL_TEST")=="1":
        assert ipc("status")["retain_workspace_focus"]
        label="org.mywm.fixture.same-label"
        a=client();b=client()
        apid,bpid=a[0].pid,b[0].pid
        assert apid!=bpid
        def lookup(pid,**extra):
            return ipc("window_identity",pid=pid,app_id=label,**extra)
        def fields(result,row):
            return dict(generation=result["generation"],id=row["id"],
                        mapping_epoch=row["mapping_epoch"],pid=row["pid"],app_id=row["app_id"])
        def rejected(action,**args):
            assert ipc_reply(action,**args)["ok"] is False
        def closes(pair):
            command(pair,"closecount")
            return tuple(map(int,get(pair[1],"CLOSE_WIRE")[1:]))
        other=lookup(bpid)
        # A generation and a legacy id are not a published mapping receipt.
        # The close path must not initialise even a correct guessed epoch.
        guessed=dict(generation=other["generation"],id=a[2],pid=apid,app_id=label,mapping_epoch=1)
        rejected("close_verified",**guessed)
        assert closes(a)==(0,0)
        rejected("close_verified",**guessed)  # prior failure must not initialise
        one=lookup(apid)
        assert len(one["windows"])==len(other["windows"])==1
        assert one["generation"]==other["generation"]
        assert one["windows"][0]["id"]==a[2] and other["windows"][0]["id"]==b[2]
        exe=os.readlink(f"/proc/{apid}/exe")
        checked=lookup(apid,expected_exe=exe)
        assert checked["windows"][0]["executable_verified"] is True
        rejected("window_identity",pid=apid,app_id=label,expected_exe="/invalid/mywm-fixture")
        assert ipc("window_identity",pid=apid,app_id="other")["windows"]==[]
        command(a,"second")
        two=wait(lambda:r if len((r:=lookup(apid))["windows"])==2 else None)
        assert a[2] in {w["id"] for w in two["windows"]} and len({w["id"] for w in two["windows"]})==2
        rejected("close_verified",generation=two["generation"],pid=apid,app_id=label)
        old=fields(two,next(w for w in two["windows"] if w["id"]==a[2]))
        rejected("close_verified",**(old|{"pid":bpid}))
        rejected("close_verified",**(old|{"app_id":"other"}))
        alternate=("0" if old["generation"][0]!="0" else "1")+old["generation"][1:]
        rejected("close_verified",**(old|{"generation":alternate}))
        rejected("close_verified",**old,expected_exe="/invalid/mywm-fixture")
        assert closes(a)==(0,0) and closes(b)==(0,0)
        ipc("focus",id=b[2]);before=command(b,"status")
        ipc("move_workspace",id=a[2],workspace=1)
        assert windows()[a[2]]["rect"] is None
        hidden=lookup(apid);assert any(w["id"]==a[2] for w in hidden["windows"])
        assert ipc("close_verified",**old,expected_exe=exe)["requested"] is True
        assert closes(a)==(1,0) and closes(b)==(0,0)
        assert a[2] in windows() # application deliberately declined the close
        after=command(b,"status");assert after[:4]==before[:4],(before,after)
        command(a,"unmap");wait(lambda:a[2] not in {w["id"] for w in lookup(apid)["windows"]})
        rejected("close_verified",**old)
        command(a,"remap")
        def remapped_lookup():
            r=lookup(apid)
            return r if any(w["id"]==a[2] for w in r["windows"]) else None
        remapped=wait(remapped_lookup)
        current=fields(remapped,next(w for w in remapped["windows"] if w["id"]==a[2]))
        assert current["mapping_epoch"]!=old["mapping_epoch"]
        rejected("close_verified",**old)
        assert closes(a)==(1,0)
        command(a,"destroyroot")
        wait(lambda:a[2] not in windows())
        rejected("close_verified",**current)
        ipc("lock");wait(lambda:ipc("status")["locked"])
        rejected("window_identity",pid=bpid)
        rejected("close_verified",**fields(other,other["windows"][0]))
        assert closes(b)==(0,0)
        print("VERIFIED_WINDOW_MANAGEMENT_EXACT_CLOSE_ONLY_PASS",flush=True)
        sys.exit(0)
    if os.environ.get("MYWM_POPUP_TEST_DOMAINS")=="1":
        def super_s():
            ipc("input_sequence",events=[{"action":"key","code":125,"pressed":True},
              {"action":"key","code":31,"pressed":True},{"action":"key","code":31,"pressed":False},
              {"action":"key","code":125,"pressed":False}])
        def open_menu(pair):
            ipc("focus",id=pair[2]);prior=command(pair,"status")
            click(pair[2],True,273)
            wait(lambda:command(pair,"status")[10]==prior[10]+1)
            result=command(pair,"popup 1 0");assert result[0]==1 and result[12]>0,result
            ipc("button",code=273,pressed=False)
            return command(pair,"status")
        a=client();a0=open_menu(a);super_s();wait(lambda:ipc("status")["bank"]=="special")
        hidden_a=command(a,"status")
        assert hidden_a[0]==a0[0] and hidden_a[5]==a0[5] and hidden_a[19]==a0[19],(a0,hidden_a)
        b=client();b0=open_menu(b);a1=command(a,"status")
        assert a1[0]==a0[0] and a1[5]==a0[5] and a1[19]==a0[19],a1
        ipc("input_sequence",events=[{"action":"key","code":30,"pressed":True},{"action":"key","code":30,"pressed":False}])
        assert command(b,"status")[3]==b0[3]+1 and command(a,"status")[3]==a1[3]
        super_s();wait(lambda:ipc("status")["bank"]=="normal")
        a2=command(a,"status");b2=command(b,"status")
        assert a2[0]==a0[0] and a2[5]==a0[5] and a2[19]==a0[19]
        assert b2[0]==b0[0] and b2[5]==b0[5] and b2[19]==b0[19]
        print("DOMAIN_REAL_SUPER_S_BOTH_POPUPS_AND_WIRE_FOCUS_RETAINED_PASS",flush=True)
        ipc("workspace",bank="normal",slot=2)
        other=client();other0=open_menu(other)
        ipc("input_sequence",events=[{"action":"key","code":30,"pressed":True},{"action":"key","code":30,"pressed":False}])
        assert command(other,"status")[3]==other0[3]+1
        ipc("workspace",bank="normal",slot=1)
        for pair,prior in ((a,a2),(b,b2),(other,other0)):
            current=command(pair,"status")
            assert all(current[i]==prior[i] for i in (0,5,19)),(prior,current)
        assert command(a,"status")[3]==a2[3] and command(b,"status")[3]==b2[3]
        print("DOMAIN_SAME_BANK_WORKSPACE_POPUP_RETENTION_PASS",flush=True)
        # Ordinary focus change in the same workspace still genuinely dismisses
        # its own popup; the independent hidden special popup remains live.
        c=client();ipc("focus",id=c[2]);lost=wait(lambda:(v if (v:=command(a,"status"))[5]>a2[5] else None))
        assert lost[19]>a2[19] and command(b,"status")[5]==b2[5],lost
        print("DOMAIN_ORDINARY_SAME_BANK_LEAVE_AND_INDEPENDENT_POPUP_PASS",flush=True)
        command(a,"clear")
        ipc("lock");wait(lambda:ipc("status")["locked"])
        retired=command(other,"status");assert retired[5]>other0[5] and retired[19]>other0[19],retired
        locked=command(b,"status");assert locked[5]>b2[5] and locked[19]>b2[19],locked
        print("DOMAIN_GLOBAL_LOCK_RETIRES_HIDDEN_POPUP_PASS",flush=True)
        sys.exit(0)
    a=client();b=client();aid=a[2];bid=b[2]
    if os.getenv("MYWM_POPUP_TEST_LATE_POINTER")=="1":
        def probe(pair):
            command(pair,"probe")
            return list(map(int,get(pair[1],"POINTER_PROBE")[1:]))
        for owner,peer in ((a,b),(b,a)):
            ipc("focus",id=owner[2])
            x,y,w,h=windows()[owner[2]]["rect"]
            ipc("pointer",x=x+w//3,y=y+h//3)
            wait(lambda:command(owner,"status")[1]==0)
            # Use the live original resource as the oracle for surface,
            # serial and local fixed-point coordinates, including offsets.
            assert probe(peer)==[0,0,0,0],peer[2]
            for _ in range(2):
                result=probe(owner)
                assert result==[1,1,1,0],(owner[2],result)
            old=command(owner,"status")
            ipc("button",code=273,pressed=True)
            wait(lambda:command(owner,"status")[10]==old[10]+1)
            assert command(owner,"popup 1 0")[12]>0
            ipc("button",code=273,pressed=False)
            assert command(owner,"status")[11]==old[11]+1
            command(owner,"clear")
        print("LATE_POINTER_FOCUS_SERIAL_COORDS_FRAME_PEER_AND_POPUP_PASS",flush=True)
        sys.exit(0)
    if os.getenv("MYWM_POPUP_TEST_DRAWER_RELEASE")=="1":
        def drawer():
            ipc("input_sequence",events=[dict(action="key",code=code,pressed=pressed)
                for code,pressed in ((125,True),(30,True),(30,False),(125,False))])
        def point(pair):
            x,y,w,h=windows()[pair[2]]["rect"]
            ipc("pointer",x=x+w//3,y=y+h//3)
            wait(lambda:command(pair,"status")[1]==0)
        # The drawer takes the press. Close it by keyboard while the
        # mouse is still down, then release over the same or a new client.
        for target in (a,b):
            ipc("focus",id=aid)
            point(a)
            before=[command(p,"status")[8:12] for p in (a,b)]
            drawer()
            ipc("button",code=273,pressed=True)
            assert [command(p,"status")[8:12] for p in (a,b)]==before
            drawer()
            point(target)
            ipc("button",code=273,pressed=False)
            after=[command(p,"status")[8:12] for p in (a,b)]
            assert after==before,(target[2],before,after)
            # No recovery click. The next press must have a usable serial.
            old=before[int(target is b)]
            click(target[2],True,273)
            press=wait(lambda:v if (v:=command(target,"status"))[10]==old[2]+1 else None)
            assert press[4] and press[11]==old[3],press
            popup=command(target,"popup 1 0")
            assert popup[0]==1 and popup[12]>0,popup
            ipc("button",code=273,pressed=False)
            end=command(target,"status")
            assert end[10:12]==[old[2]+1,old[3]+1],(old,end)
            command(target,"clear")
        print("DRAWER_RELEASE_SAME_AND_PEER_NO_ORPHAN_FRESH_POPUP_PASS",flush=True)
        sys.exit(0)
    if os.environ.get("MYWM_POPUP_TEST_REPLACED_QUEUED_HIT") == "1":
        variant=os.environ.get("MYWM_POPUP_TEST_REPLACED_QUEUED_VARIANT","complete")
        assert variant in ("complete","held","overlap","healthy-after","restored"),variant
        assert not baseline_negative or variant=="complete"
        # One ordinary display is deliberate: test exact client/surface
        # ownership separately from cross-display routing. Every button and
        # motion uses the existing normal private compositor IPC entry point.
        assert configured_focus == "0", "fixture needs explicitly ordinary focus configuration"
        assert not ipc("status")["retain_workspace_focus"]
        # Original stale-hit fixture deliberately tiles A. A tiled drop
        # without a target retiles; persistent floating movement/resize
        # therefore needs a separately verified real floating A.
        super_pending=os.environ.get("MYWM_SUPER_PENDING_EXPECT")
        floating_a=super_pending in ("candidate","candidate-right","candidate-retained","held-control")
        float_rect=[40,40,1100,600]
        if floating_a:
            ipc("geometry",id=aid,x=float_rect[0],y=float_rect[1],width=float_rect[2],height=float_rect[3])
        # Higher floating B covers only the later point, as before.
        ipc("geometry",id=bid,x=850,y=260,width=240,height=160)
        command(b,"status");command(a,"status")
        def placed():
            ws=windows()
            ar,br=ws[aid]["rect"],ws[bid]["rect"]
            if not ar or not br or not ws[bid]["floating"] or ws[aid]["floating"]!=floating_a:
                return None
            if br!=[850,260,240,160] or (floating_a and ar!=float_rect):
                return None
            return ar,br
        ar,br=wait(placed)
        ax,ay,aw,ah=ar;bx,by,bw,bh=br
        first=(ax+max(1,aw//3),ay+max(1,ah//3))
        later=(bx+bw//2,by+bh//2)
        def contains(rect,point):
            x,y,w,h=rect; px,py=point
            return x<=px<x+w and y<=py<y+h
        assert contains(ar,first) and contains(ar,later)
        assert not contains(br,first) and contains(br,later), (ar,br,first,later)

        def move(point):
            ipc("pointer",x=point[0],y=point[1])
            pos=ipc("pointer_position")
            assert (pos["x"],pos["y"])==point,(pos,point)
        def down(): ipc("button",code=273,pressed=True)
        def up(): ipc("button",code=273,pressed=False)
        def pair(): down();up()
        def right(pair_state): return pair_state[10:12]

        # A floating B with its ordinary full region really owns the later
        # point; when B commits an empty input region, the same point really
        # belongs to A's root, without changing either window geometry.
        move(later)
        wait(lambda:command(b,"status")[1]==0 and command(a,"status")[1]==-1)
        # MyWM focus-follows-pointer uses Smithay Space::element_under,
        # which filters the committed surface input region. Clearing B's
        # region makes A the actual hit even at the same geometry point.
        def wire_current(state,target):
            assert len(state)==20 and state[0]==target,state
            assert state[18]>=state[19]>=0, state
            assert state[18]-state[19]==int(target!=-1),state
        def focus_delta(old,new,target):
            wire_current(old,old[0]);wire_current(new,target)
            enters=new[18]-old[18];leaves=new[19]-old[19]
            assert enters>=0 and leaves>=0,(old,new)
            assert enters-leaves==int(target!=-1)-int(old[0]!=-1),(old,new)
        def root_focus(owner,other,owner_id,other_id):
            ws=windows()
            assert ws[owner_id]["focused"] and not ws[other_id]["focused"],ws
            wire_current(owner,0);wire_current(other,-1)
        b_left=command(b,"status");a_left=command(a,"status")
        root_focus(b_left,a_left,bid,aid)
        assert b_left[1]==0 and a_left[1]==-1,(a_left,b_left)
        ipc("button",code=272,pressed=True);ipc("button",code=272,pressed=False)
        b_focus=wait(lambda:v if (v:=command(b,"status"))[0]==0 and v[1]==0
                     and v[8:10]==[b_left[8]+1,b_left[9]+1] else None)
        a_unfocused=command(a,"status")
        root_focus(b_focus,a_unfocused,bid,aid)
        focus_delta(b_left,b_focus,0);focus_delta(a_left,a_unfocused,-1)
        assert a_unfocused[8:12]==a_left[8:12],a_unfocused
        assert right(b_focus)==right(b_left)
        # Capture real B-root ownership and complete positive-control
        # left delivery before changing the region, without assuming an
        # intermediate keyboard state during commit dispatch.
        a_region_before=command(a,"status");b_region_before=command(b,"status")
        root_focus(b_region_before,a_region_before,bid,aid)
        assert a_region_before[1]==-1 and b_region_before[1]==0,(a_region_before,b_region_before)
        assert a_region_before[8:12]==a_unfocused[8:12] and b_region_before[8:12]==b_focus[8:12]
        focus_delta(a_unfocused,a_region_before,-1);focus_delta(b_focus,b_region_before,0)
        command(b,"emptyinput")
        move(later)
        a_hover=wait(lambda:v if (v:=command(a,"status"))[0]==0 and v[1]==0 else None)
        b_hover=command(b,"status")
        root_focus(a_hover,b_hover,aid,bid)
        assert b_hover[1]==-1,b_hover
        focus_delta(a_region_before,a_hover,0);focus_delta(b_region_before,b_hover,-1)
        assert a_hover[18]>a_region_before[18] and b_hover[19]>b_region_before[19],(a_hover,b_hover)
        assert a_hover[8:12]==a_region_before[8:12] and b_hover[8:12]==b_region_before[8:12]
        assert placed()==(ar,br)
        move(first)
        a_before=wait(lambda:v if (v:=command(a,"status"))[0]==0 and v[1]==0 else None)
        b_before=command(b,"status")
        root_focus(a_before,b_before,aid,bid)
        assert b_before[1]==-1,b_before
        focus_delta(a_hover,a_before,0);focus_delta(b_hover,b_before,-1)
        assert a_before[8:12]==a_hover[8:12] and b_before[8:12]==b_hover[8:12]
        ipc("button",code=272,pressed=True);ipc("button",code=272,pressed=False)
        before=wait(lambda:v if (v:=command(a,"status"))[0]==0 and v[1]==0
                    and v[8:10]==[a_before[8]+1,a_before[9]+1] else None)
        b_after=command(b,"status")
        root_focus(before,b_after,aid,bid)
        focus_delta(a_before,before,0);focus_delta(b_before,b_after,-1)
        assert right(before)==right(a_before) and b_after[8:12]==b_before[8:12]
        assert placed()==(ar,br)
        print("QUEUED_HIT_PREFLIGHT_ACTUAL_B_FULL_AND_A_EMPTY_REGION_HITS",first,later,flush=True)
        print("QUEUED_HIT_EMPTY_REGION_HOVER_ROOT_WIRE_FOCUS_A_FROM_B_THEN_LEFT_CLICK",a_region_before[18:20],a_hover[18:20],b_region_before[18:20],b_hover[18:20],flush=True)

        if super_pending is not None:
            print("SUPER_PENDING_EXACT_LAYOUT_MODE",floating_a,ar,br,flush=True)
        if super_pending=="baseline-tiled-control":
            # Genuine ordinary no-role baseline: tiled A translates while
            # held, then original tiling is restored on non-target release.
            # The candidate's normal finish_drag must follow this policy.
            dx,dy=36,22;dest=(first[0]+dx,first[1]+dy)
            assert not floating_a and contains(ar,dest) and not contains(br,dest)
            assert placed()==(ar,br)
            changed=[ar[0]+dx,ar[1]+dy,*ar[2:]]
            ipc("key",code=125,pressed=True);ipc("button",code=272,pressed=True)
            try:
                move(dest)
                wait(lambda:windows()[aid]["rect"]==changed)
                wr=windows();assert wr[aid]["rect"]==changed and wr[bid]["rect"]==br,(wr,changed,br)
                assert command(a,"status")[8:12]==before[8:12] and command(b,"status")[8:12]==b_after[8:12]
                print("SUPER_PENDING_BASELINE_TILED_HELD_MOVE",wr[aid]["rect"],wr[bid]["rect"],flush=True)
            finally:
                ipc("button",code=272,pressed=False);ipc("key",code=125,pressed=False)
            deadline=time.monotonic()+.25;reads=0
            while time.monotonic()<deadline:
                assert command(a,"status")[8:12]==before[8:12] and command(b,"status")[8:12]==b_after[8:12]
                wr=windows();assert wr[aid]["rect"]==ar and wr[bid]["rect"]==br and not wr[aid]["floating"],(wr,ar,br)
                reads+=1;time.sleep(.01)
            assert reads>0
            print("SUPER_PENDING_BASELINE_TILED_RELEASE_RETILES",ar,br,reads,flush=True)
            sys.exit(0)

        # Open real raw-client xdg_popup, release its opening button, then
        # withhold two completed right-clicks behind the original live role.
        down()
        opening=wait(lambda:v if (v:=command(a,"status"))[10]==before[10]+1 else None)
        opening_peer=command(b,"status")
        root_focus(opening,opening_peer,aid,bid)
        focus_delta(before,opening,0);focus_delta(b_after,opening_peer,-1)
        assert opening[4]>0 and opening[11]==before[11]
        assert opening_peer[8:12]==b_after[8:12]
        opened=command(a,"popup 1 0");assert opened[0]==1 and opened[12]>0,opened
        up()
        old=command(a,"status");peer=command(b,"status")
        wire_current(opened,1);wire_current(old,1)
        assert old[1]==0 and right(old)==[before[10]+1,before[11]+1],old
        assert opened[18:20]==[opening[18]+1,opening[19]+1],(opening,opened)
        assert old[18:20]==opened[18:20],(opened,old)
        assert peer[0]==-1 and peer[18:20]==opening_peer[18:20],(opening_peer,peer)
        if super_pending=="held-control":down()
        else:pair()
        queued=wait(lambda:v if (v:=command(a,"status"))[5]==old[5]+1 and v[0]==-1 else None)
        assert right(queued)==right(old),queued
        # Dismissal deliberately releases keyboard ownership with
        # restore=false, so pending input waits with no keyboard focus.
        # The exact native popup leave (no root enter) must be observed.
        assert queued[18:20]==[old[18],old[19]+1],(old,queued)
        assert not windows()[aid]["focused"] and not windows()[bid]["focused"],windows()
        queued_peer=command(b,"status")
        assert queued_peer[0]==-1 and queued_peer[18:20]==peer[18:20]
        assert right(queued_peer)==right(peer)
        print("QUEUED_HIT_POPUP_DISMISS_ACTUAL_WIRE_LEAVE_NO_RESTORE",queued[18:20],queued_peer[18:20],flush=True)
        # Distinct causal check only: the first completed ordinary right
        # click is genuinely waiting on the raw client's still-live popup.
        # A fresh independent Logo+left should belong to compositor, not
        # the withheld queue. The preflight above proves exact real root
        # keyboard/pointer hit and actual popup_done before this branch.
        if super_pending is not None:
            assert super_pending in ("baseline","candidate-tiled","candidate","candidate-right","candidate-retained","held-control")
            assert variant=="complete" and not baseline_negative
            dx,dy=36,22
            dest=(first[0]+dx,first[1]+dy)
            assert contains(ar,dest) and not contains(br,dest)
            assert placed()==(ar,br)
            assert queued[8:12]==old[8:12] and queued_peer[8:12]==peer[8:12]
            assert queued[5]==old[5]+1 and queued[0]==queued_peer[0]==-1
            candidate=super_pending.startswith("candidate")
            resize=super_pending=="candidate-right"
            button=273 if resize else 272
            expected=([*ar[:2],ar[2]+dx,ar[3]+dy] if resize else [ar[0]+dx,ar[1]+dy,*ar[2:]]) if candidate else ar
            ipc("key",code=125,pressed=True)
            ipc("button",code=button,pressed=True)
            try:
                move(dest)
                if candidate:
                    wait(lambda:windows()[aid]["rect"]==expected)
                deadline=time.monotonic()+.25
                reads=0
                while time.monotonic()<deadline:
                    sa=command(a,"status");sb=command(b,"status")
                    assert sa[8:12]==old[8:12] and sb[8:12]==peer[8:12],(sa,sb)
                    assert sa[5]==old[5]+1
                    wr=windows()
                    assert wr[aid]["rect"]==expected and wr[bid]["rect"]==br,(wr,expected)
                    reads+=1
                    time.sleep(.01)
                assert reads>0
            finally:
                ipc("button",code=button,pressed=False)
                ipc("key",code=125,pressed=False)
                if super_pending=="held-control":up()
            # Both real client roundtrips before explicit role destruction:
            # no wire button leaked from the fresh Super-left sequence.
            sa=command(a,"status");sb=command(b,"status")
            assert sa[8:12]==old[8:12] and sb[8:12]==peer[8:12]
            assert sa[5]==old[5]+1
            print("SUPER_PENDING_LIVE_ROLE_WIRE_HELD",super_pending,reads,flush=True)
            final_expected=ar if not floating_a else expected
            wr=windows()
            print("SUPER_PENDING_POST_RELEASE_GEOMETRY",super_pending,wr[aid]["rect"],wr[bid]["rect"],final_expected,br,flush=True)
            assert wr[aid]["rect"]==final_expected and wr[bid]["rect"]==br and wr[aid]["floating"]==floating_a,(wr,final_expected,br)
            if super_pending=="candidate-tiled":
                print("SUPER_PENDING_CANDIDATE_TILED_RELEASE_RETILES",final_expected,br,flush=True)
            if super_pending=="candidate-retained":
                # The live old role must still gate the next real ordinary
                # same-client right action. It is not the canceled old click.
                # Actual moved A still contains dest, outside B. A normal
                # real movement re-establishes exact pointer root first.
                rect=windows()[aid]["rect"];point=(rect[0]+rect[2]//3,rect[1]+rect[3]//3)
                assert contains(rect,point) and not contains(br,point)
                move(point)
                sa=wait(lambda:v if (v:=command(a,"status"))[1]==0 else None)
                assert sa[8:12]==old[8:12] and sa[5]==old[5]+1
                pair()
                deadline=time.monotonic()+.25;reads=0
                while time.monotonic()<deadline:
                    sa=command(a,"status");sb=command(b,"status")
                    assert sa[8:12]==old[8:12] and sb[8:12]==peer[8:12]
                    assert sa[5]==old[5]+1
                    reads+=1;time.sleep(.01)
                assert reads>0
                print("SUPER_PENDING_CANDIDATE_RETIREMENT_STILL_GATES_FRESH_RIGHT",reads,flush=True)
            command(a,"clear")
            if super_pending in ("baseline","held-control"):
                # The predicted bug must be positively demonstrated: no
                # compositor movement and the withheld Super-left pair
                # is now delivered to original A as an ordinary click.
                wanted=[old[8]+1,old[9]+1,old[10]+1,old[11]+1]
                after=wait(lambda:v if (v:=command(a,"status"))[8:12]==wanted else None)
                assert windows()[aid]["rect"]==ar
                print("SUPER_PENDING_BASELINE_BLOCKED_DRAG_AND_REPLAYED_LEFT" if super_pending=="baseline" else "SUPER_PENDING_OVERLAP_HELD_STREAM_PRESERVED",after[8:12],flush=True)
            else:
                # Root-approved policy cancels obsolete queued ordinary
                # click when a new compositor gesture takes precedence.
                wanted=old[8:12]
                if super_pending=="candidate-retained":wanted=[old[8],old[9],old[10]+1,old[11]+1]
                after=wait(lambda:v if (v:=command(a,"status"))[8:12]==wanted else None)
                deadline=time.monotonic()+.25;reads=0
                while time.monotonic()<deadline:
                    assert command(a,"status")[8:12]==wanted
                    assert command(b,"status")[8:12]==peer[8:12]
                    reads+=1;time.sleep(.01)
                assert reads>0
                print("SUPER_PENDING_CANDIDATE_COMPOSITOR_RESIZE_NO_REPLAY" if resize else "SUPER_PENDING_CANDIDATE_COMPOSITOR_MOVE_NO_REPLAY",after[8:12],flush=True)
                if super_pending=="candidate-retained":
                    print("SUPER_PENDING_CANDIDATE_ONLY_NEW_RIGHT_ON_ROLE_RETIREMENT",after[8:12],flush=True)
            assert command(b,"status")[8:12]==peer[8:12]
            # Positive control, same raw client now has no old role:
            # genuine normal Super-left moves while held with no wire click.
            rect=windows()[aid]["rect"];x,y,w,h=rect
            start=(x+w//3,y+h//3);control=(start[0]+dx,start[1]+dy)
            assert contains(rect,control) and not contains(br,start) and not contains(br,control)
            move(start);before_control=wait(lambda:v if (v:=command(a,"status"))[1]==0 else None)
            ipc("key",code=125,pressed=True);ipc("button",code=272,pressed=True)
            try:
                move(control)
                target=[rect[0]+dx,rect[1]+dy,*rect[2:]]
                wait(lambda:windows()[aid]["rect"]==target)
            finally:
                ipc("button",code=272,pressed=False);ipc("key",code=125,pressed=False)
            assert command(a,"status")[8:12]==before_control[8:12]
            assert command(b,"status")[8:12]==peer[8:12]
            final_control=target if floating_a else rect
            wr=windows()
            assert wr[aid]["rect"]==final_control and wr[bid]["rect"]==br and wr[aid]["floating"]==floating_a,(wr,final_control,br)
            print("SUPER_PENDING_NO_ROLE_CONTROL_REAL_MOVE_NO_WIRE_BUTTON",flush=True)
            sys.exit(0)
        move(later)
        if variant=="held":
            down()
        elif variant=="overlap":
            down();ipc("button",code=272,pressed=True)
            up();ipc("button",code=272,pressed=False)
        else:pair()
        held_a=command(a,"status");held_b=command(b,"status")
        assert right(held_a)==right(old) and right(held_b)==right(peer),(held_a,held_b)
        assert held_a[5]==old[5]+1
        assert held_a[0]==held_b[0]==-1 and held_a[18:20]==queued[18:20] and held_b[18:20]==queued_peer[18:20],(held_a,held_b)
        # Park the actual cursor on the first original target before B
        # commits the replacement region. Moving to B after this commit
        # would be a fresh independent action and would legitimately cancel
        # the pending sequence; do not do that.
        move(first)
        if variant=="healthy-after":
            # Independent third click still targets A and must not be
            # discarded merely because the middle group became stale.
            pair()
        command(b,"normalinput")
        if variant=="restored":
            # A replacement that disappears before actual retirement does
            # not invalidate the exact original A surface/origin receipt.
            command(b,"emptyinput")
        assert placed()==(ar,br),placed()
        # No new activation or ownership change during this genuine
        # independent region commit. The no-focus interval is expected
        # after popup dismissal until the original receipt retires.
        assert not windows()[aid]["focused"] and not windows()[bid]["focused"],windows()
        fenced_a=command(a,"status");fenced_b=command(b,"status")
        assert fenced_a[5]==old[5]+1 and right(fenced_a)==right(old)
        assert right(fenced_b)==right(peer),fenced_b
        assert fenced_a[8:10]==old[8:10] and fenced_b[8:10]==peer[8:10],(fenced_a,fenced_b)
        assert fenced_a[0]==fenced_b[0]==-1 and fenced_a[18:20]==held_a[18:20] and fenced_b[18:20]==held_b[18:20],(fenced_a,fenced_b)
        print("QUEUED_HIT_B_REGION_COMMIT_WIRE_FOCUS_UNCHANGED",fenced_a[18:20],fenced_b[18:20],flush=True)
        if variant=="complete":
            print("QUEUED_HIT_TWO_COMPLETED_CLICKS_HELD_REGION_REPLACED_WITHOUT_FOCUS",flush=True)
        else:
            print("QUEUED_HIT_VARIANT_HELD_REGION_RECEIPTS",variant,flush=True)

        # Acknowledge actual original popup destruction. The first click
        # remains valid and must complete; the second captured click did not
        # belong to the newly exposed B. Baseline-negative mode deliberately
        # requires the precise misdelivery, never an arbitrary failure.
        command(a,"clear")
        expected_a=[old[10]+1,old[11]+1]
        if variant in ("healthy-after","restored"):
            expected_a=[old[10]+2,old[11]+2]
        delivered=wait(lambda:v if right(v:=command(a,"status"))==expected_a else None)
        assert right(delivered)==expected_a,delivered
        assert delivered[8:10]==old[8:10],delivered
        assert delivered[0]==0 and delivered[18:20]==[fenced_a[18]+1,fenced_a[19]],(fenced_a,delivered)
        assert windows()[aid]["focused"] and not windows()[bid]["focused"],windows()
        restored_b=command(b,"status")
        assert restored_b[0]==-1 and restored_b[18:20]==fenced_b[18:20],(fenced_b,restored_b)
        print("QUEUED_HIT_RETIREMENT_ACTUAL_WIRE_ROOT_FOCUS_RESTORED",delivered[18:20],restored_b[18:20],flush=True)
        # Both client round trips run after exact retirement; repeat the
        # readback across a bounded settling window to reject late delivery.
        expected_b=[peer[10]+1,peer[11]+1] if baseline_negative else right(peer)
        if baseline_negative:
            wait(lambda:right(command(b,"status"))==expected_b)
        deadline=time.monotonic()+.25
        settling_reads=0
        while time.monotonic()<deadline:
            settled_a=command(a,"status");settled_b=command(b,"status")
            assert right(settled_a)==expected_a
            assert right(settled_b)==expected_b,(peer,settled_b)
            assert settled_a[8:10]==old[8:10] and settled_b[8:10]==peer[8:10],(settled_a,settled_b)
            assert settled_a[0]==0 and settled_a[18:20]==delivered[18:20]
            assert settled_b[0]==-1 and settled_b[18:20]==restored_b[18:20]
            settling_reads+=1
            time.sleep(.02)
        assert settling_reads>=1, "no actual repeated peer readback in settling window"
        if variant=="complete":
            print("QUEUED_HIT_BASELINE_REPLACEMENT_RECEIVED_STALE_CLICK" if baseline_negative
                  else "QUEUED_HIT_REPLACEMENT_ZERO_DELIVERIES_FIRST_ORIGINAL_EXACT",flush=True)
        else:
            print("QUEUED_HIT_VARIANT_EXACT_DELIVERIES",variant,expected_a,expected_b,flush=True)
        if variant=="restored":
            command(b,"normalinput")
            assert windows()[aid]["focused"] and not windows()[bid]["focused"],windows()

        # Fresh ordinary B click at the unchanged later position must still
        # be admitted, proving this is not disabled input or failed hit.
        move(later)
        wait(lambda:command(b,"status")[1]==0 and command(a,"status")[1]==-1)
        fresh_b=wait(lambda:v if (v:=command(b,"status"))[0]==0 and v[1]==0 else None)
        fresh_a=command(a,"status")
        assert right(fresh_b)==expected_b
        assert right(fresh_a)==expected_a,(old,fresh_a)
        root_focus(fresh_b,fresh_a,bid,aid)
        focus_delta(delivered,fresh_a,-1);focus_delta(restored_b,fresh_b,0)
        assert fresh_b[18]>restored_b[18] and fresh_a[19]>delivered[19],(fresh_a,fresh_b)
        if variant=="held":
            # Actual physical up occurs over B after role retirement.
            # It must drain to neither client, then a fresh B click works.
            up()
            drained_a=command(a,"status");drained_b=command(b,"status")
            assert right(drained_a)==right(fresh_a) and right(drained_b)==right(fresh_b),(drained_a,drained_b)
            root_focus(drained_b,drained_a,bid,aid)
            assert drained_a[18:20]==fresh_a[18:20] and drained_b[18:20]==fresh_b[18:20]
            print("QUEUED_HIT_STALE_HELD_UP_DRAINED_EXACT",flush=True)
        pair()
        new_b=wait(lambda:v if right(v:=command(b,"status"))==[fresh_b[10]+1,fresh_b[11]+1] else None)
        fresh_done_a=command(a,"status")
        assert right(fresh_done_a)==right(fresh_a),(fresh_a,new_b)
        root_focus(new_b,fresh_done_a,bid,aid)
        focus_delta(fresh_b,new_b,0);focus_delta(fresh_a,fresh_done_a,-1)
        print("QUEUED_HIT_FRESH_REPLACEMENT_CLICK_EXACT_CONTROL",flush=True)
        sys.exit(0)
    if os.environ.get("MYWM_POPUP_TEST_RETIREMENT") == "1":
        def open_menu(pair,nested=False):
            ipc("focus",id=pair[2]);prior=command(pair,"status")
            click(pair[2],True,273)
            wait(lambda:(v if (v:=command(pair,"status"))[10]==prior[10]+1 else None))
            popup=command(pair,"popup 1 0");assert popup[0]==1 and popup[12]>0,popup
            ipc("button",code=273,pressed=False)
            if nested:assert command(pair,"popup 2 1")[0]==2
            return command(pair,"status")
        # The raw client deliberately retains the old roles after popup_done.
        # Both nested roles must retire; physical mixed down/up before receipt
        # must remain ordered and balanced, and no duplicate button may appear.
        old=open_menu(a,nested=True);peer=command(b,"status")
        click(aid,True,273)
        # Actual movement while held must not relocate the original press
        # to the later cursor position, and paired times remain hardware times.
        x,y,w,h=windows()[aid]["rect"]
        ipc("pointer",x=x+max(1,w//3)+7,y=y+max(1,h//3)+5)
        ipc("button",code=272,pressed=True)
        time.sleep(.045)
        ipc("button",code=273,pressed=False)
        ipc("button",code=272,pressed=False)
        delayed=wait(lambda:(v if (v:=command(a,"status"))[5]==old[5]+2 else None))
        assert delayed[8:12]==old[8:12],(old,delayed)
        command(a,"destroy 2")
        partial=command(a,"status");assert partial[8:12]==old[8:12],partial
        command(a,"destroy 1")
        complete=wait(lambda:(v if (v:=command(a,"status"))[8:12]==[x+1 for x in old[8:12]] else None))
        assert complete[13]==old[5]+2 and command(b,"status")[8:12]==peer[8:12],complete
        assert complete[14:16]==old[14:16] and ((complete[17]-complete[16]) & 0xffffffff)>=40,(old,complete)
        command(a,"clear")
        print("POPUP_RETIREMENT_NESTED_DELAYED_MIXED_BALANCED",flush=True)
        # The budget must never strand a withheld physical release, even
        # if this noncooperative client never destroys its dismissed popup.
        old=open_menu(a)
        click(aid,True,273);ipc("button",code=273,pressed=False)
        for _ in range(15):
            ipc("button",code=273,pressed=True);ipc("button",code=273,pressed=False)
        ipc("button",code=272,pressed=True) # actual edge 33 invalidates backlog
        ipc("button",code=272,pressed=False)
        exhausted=command(a,"status")
        assert exhausted[8:12]==old[8:12] and exhausted[5]==old[5]+1,exhausted
        # A new physical click after the old backlog was discarded is
        # still subject to the live role retirement, not a new unsafe path.
        click(aid,True,273);ipc("button",code=273,pressed=False)
        later=command(a,"status");assert later[8:12]==old[8:12],later
        command(a,"clear")
        admitted=wait(lambda:(v if (v:=command(a,"status"))[10:12]==[old[10]+1,old[11]+1] else None))
        fresh=open_menu(a);assert fresh[10:12]==[old[10]+2,old[11]+2],fresh
        command(a,"clear")
        print("POPUP_RETIREMENT_OVERFLOW_DRAIN_NO_STUCK_BUTTON",flush=True)
        # An independent client is not held hostage by a non-retiring
        # popup; the old completed click cannot later steal its focus.
        old=open_menu(a);peer=command(b,"status")
        click(aid,True,273);ipc("button",code=273,pressed=False)
        click(bid,True,273);ipc("button",code=273,pressed=False)
        recv=wait(lambda:(v if (v:=command(b,"status"))[10:12]==[peer[10]+1,peer[11]+1] else None))
        assert command(a,"status")[8:12]==old[8:12],recv
        command(a,"clear")
        assert command(a,"status")[8:12]==old[8:12]
        print("POPUP_RETIREMENT_UNRELATED_CLIENT_IMMEDIATE",flush=True)
        # An actual workspace transition invalidates a withheld hold.
        old=open_menu(a);click(aid,True,273)
        waited=wait(lambda:(v if (v:=command(a,"status"))[5]==old[5]+1 else None))
        assert waited[10:12]==old[10:12]
        ipc("workspace",workspace=1);ipc("button",code=273,pressed=False)
        command(a,"clear");ipc("workspace",workspace=0)
        assert command(a,"status")[10:12]==old[10:12]
        fresh=open_menu(a);assert fresh[10:12]==[old[10]+1,old[11]+1],fresh
        command(a,"clear")
        print("POPUP_RETIREMENT_WORKSPACE_CANCEL_PAIRED",flush=True)
        # An actual target can become unmapped while its client and
        # dismissed popup role remain live. No stale click or release may
        # go to the now-visible peer.
        target=client();tid=target[2]
        old=open_menu(target);click(tid,True,273)
        waited=wait(lambda:(v if (v:=command(target,"status"))[5]==old[5]+1 else None))
        assert waited[10:12]==old[10:12]
        peer=command(b,"status");command(target,"unmap")
        ipc("button",code=273,pressed=False);command(target,"clear")
        assert command(target,"status")[10:12]==old[10:12]
        assert command(b,"status")[10:12]==peer[10:12]
        target[0].terminate();target[0].wait(timeout=3)
        print("POPUP_RETIREMENT_UNMAPPED_TARGET_NO_STALE_BUTTON",flush=True)
        # The receiving surface can disappear before its popup acknowledges.
        old=open_menu(a);click(aid,True,273)
        waited=wait(lambda:(v if (v:=command(a,"status"))[5]==old[5]+1 else None))
        assert waited[10:12]==old[10:12]
        a[0].terminate();a[0].wait(timeout=3)
        ipc("button",code=273,pressed=False)
        peer=command(b,"status");click(bid,True,273);ipc("button",code=273,pressed=False)
        recv=wait(lambda:(v if (v:=command(b,"status"))[10:12]==[peer[10]+1,peer[11]+1] else None))
        print("POPUP_RETIREMENT_DEAD_CLIENT_NO_ORPHAN_RELEASE",flush=True)
        sys.exit(0)
    if os.environ.get("MYWM_POPUP_TEST_SAME_ROOT_REOPEN") == "1":
        ipc("focus",id=aid)
        before=command(a,"status");peer=command(b,"status")
        click(aid,True,273)
        wait(lambda:(v if (v:=command(a,"status"))[10]==before[10]+1 else None))
        opened=command(a,"popup 1 0")
        assert opened[0]==1 and opened[12]>0,opened
        ipc("button",code=273,pressed=False)
        old=command(a,"status")
        assert old[10]==before[10]+1 and old[11]==before[11]+1 and old[0]==1,old
        # Pointer stayed at the original root position, outside the actual
        # popup input region. Do not move or dismiss between right presses.
        assert old[1]==0,old
        ipc("button",code=273,pressed=True)
        if baseline_negative:
            second=wait(lambda:(v if (v:=command(a,"status"))[10]==old[10]+1 else None))
            assert second[5]==old[5] and second[13]==old[5] and second[0]==1,second
            print("SAME_ROOT_BASELINE_SECOND_RIGHT_DELIVERED_WITH_OLD_POPUP_STILL_ACTIVE",second[4],flush=True)
            command(a,"clear")
        else:
            done=wait(lambda:(v if (v:=command(a,"status"))[5]==old[5]+1 else None))
            assert done[10:12]==old[10:12],done
            command(a,"clear")
            second=wait(lambda:(v if (v:=command(a,"status"))[10]==old[10]+1 else None))
            assert second[5]==old[5]+1 and second[13]==old[5]+1 and second[0]==0,second
            print("SAME_ROOT_OLD_POPUP_DESTROY_PRECEDES_FRESH_RIGHT",second[4],flush=True)
        # Real clients destroy dismissed popup roles before creating a new
        # one. Use the exact physical second press serial, never replay it.
        menu=command(a,"popup 1 0")
        assert menu[0]==1 and menu[12]>0,menu
        ipc("button",code=273,pressed=False)
        released=command(a,"status")
        assert released[10]==old[10]+1 and released[11]==old[11]+1,released
        assert command(b,"status")[8:12]==peer[8:12]
        print("SAME_ROOT_SECOND_SERIAL_CAN_MAP_FRESH_ROLE",menu[4],flush=True)
        # Right inside the actual popup remains the client's event; the
        # compositor must not claim its own popup surface is outside.
        x,y,w,h=windows()[aid]["rect"]
        ipc("pointer",x=x+70,y=y+70)
        inside=wait(lambda:(v if (v:=command(a,"status"))[1]==1 else None))
        ipc("button",code=273,pressed=True)
        inside_press=wait(lambda:(v if (v:=command(a,"status"))[10]==inside[10]+1 else None))
        assert inside_press[5]==inside[5] and inside_press[0]==1,inside_press
        ipc("button",code=273,pressed=False)
        assert command(a,"status")[11]==inside[11]+1
        print("SAME_ROOT_INSIDE_POPUP_RIGHT_PRESERVED",flush=True)
        command(a,"child")
        ipc("pointer",x=x+70,y=y+70)
        child_hit=wait(lambda:(v if (v:=command(a,"status"))[1]==5 else None))
        ipc("button",code=273,pressed=True)
        child_press=wait(lambda:(v if (v:=command(a,"status"))[10]==child_hit[10]+1 else None))
        assert child_press[5]==child_hit[5] and child_press[0]==1,child_press
        ipc("button",code=273,pressed=False)
        print("SAME_ROOT_POPUP_SUBSURFACE_RIGHT_PRESERVED",flush=True)
        submenu=command(a,"popup 2 1");assert submenu[0]==2,submenu
        for label,point,focus in (("parent",(x+110,y+70),1),("submenu",(x+120,y+120),2)):
            ipc("pointer",x=point[0],y=point[1])
            hit=wait(lambda:(v if (v:=command(a,"status"))[1]==focus else None))
            ipc("button",code=273,pressed=True)
            press=wait(lambda:(v if (v:=command(a,"status"))[10]==hit[10]+1 else None))
            assert press[5]==hit[5] and press[0]==2,press
            ipc("button",code=273,pressed=False)
            print("SAME_ROOT_POPUP_TREE_RIGHT_PRESERVED",label,flush=True)
        command(a,"clear")
        # Same-client separate toplevel is outside this popup tree, not
        # a reason to consume a fresh right press.
        old_windows=set(windows());command(a,"second")
        second_root,=wait(lambda:set(windows())-old_windows)
        ipc("focus",id=aid);prior=command(a,"status");click(aid,True,273)
        wait(lambda:(v if (v:=command(a,"status"))[10]==prior[10]+1 else None))
        assert command(a,"popup 1 0")[12]>0
        ipc("button",code=273,pressed=False)
        old=command(a,"status");click(second_root,True,273)
        if not baseline_negative:
            done=wait(lambda:(v if (v:=command(a,"status"))[5]==old[5]+1 else None))
            assert done[10:12]==old[10:12],done
            command(a,"clear")
        second=wait(lambda:(v if (v:=command(a,"status"))[10]==old[10]+1 else None))
        assert second[1]==4,second
        if baseline_negative:
            assert second[5]==old[5] and second[13]==old[5],second
        else:
            assert second[5]==old[5]+1 and second[13]==old[5]+1 and second[0]==4,second
        ipc("button",code=273,pressed=False);command(a,"clear")
        print("SAME_CLIENT_OTHER_TOPLEVEL_OUTSIDE_RIGHT_CONTROL",flush=True)
        # A held same-client popup stream still belongs to its client.
        ipc("focus",id=aid);prior=command(a,"status");click(aid,True)
        wait(lambda:(v if (v:=command(a,"status"))[8]==prior[8]+1 else None))
        assert command(a,"popup 1 0")[12]>0
        held=command(a,"status")
        ipc("button",code=273,pressed=True)
        second=wait(lambda:(v if (v:=command(a,"status"))[10]==held[10]+1 else None))
        assert second[5]==held[5] and second[0]==1,second
        ipc("button",code=273,pressed=False);release()
        done=command(a,"status");assert done[9]==prior[9]+1 and done[11]==held[11]+1,done
        command(a,"clear")
        print("SAME_CLIENT_HELD_OUTSIDE_PRESS_AND_RELEASES_PRESERVED",flush=True)
        # Unheld left stays in the existing client popup behavior.
        prior=command(a,"status");click(aid,True,273)
        wait(lambda:(v if (v:=command(a,"status"))[10]==prior[10]+1 else None))
        assert command(a,"popup 1 0")[12]>0
        ipc("button",code=273,pressed=False)
        old=command(a,"status");ipc("button",code=272,pressed=True)
        left=wait(lambda:(v if (v:=command(a,"status"))[8]==old[8]+1 else None))
        assert left[5]==old[5] and left[0]==1,left
        release();command(a,"clear")
        print("SAME_CLIENT_OUTSIDE_LEFT_PRESERVED",flush=True)
        # Empty actual input region yields no recipient. Neither popup
        # handoff nor a fresh client click can be manufactured.
        prior=command(a,"status");click(aid,True,273)
        wait(lambda:(v if (v:=command(a,"status"))[10]==prior[10]+1 else None))
        assert command(a,"popup 1 0")[12]>0
        ipc("button",code=273,pressed=False)
        old=command(a,"status");command(a,"emptyinput")
        x,y,w,h=windows()[aid]["rect"];ipc("pointer",x=x+max(1,w//3),y=y+max(1,h//3))
        wait(lambda:command(a,"status")[1]==-1)
        ipc("button",code=273,pressed=True);ipc("button",code=273,pressed=False)
        absent=command(a,"status")
        assert absent[10]==old[10] and absent[11]==old[11] and absent[5]==old[5]+1,absent
        command(a,"clear");command(a,"normalinput")
        print("POPUP_NO_ACTUAL_HIT_NO_CLIENT_PRESS",flush=True)
        print("SAME_ROOT_REOPEN_NATIVE_PASS",flush=True)
        sys.exit(0)
    if os.environ.get("MYWM_POPUP_TEST_EXPLICIT_MODAL_HELD") == "1":
        def chord():
            for code,pressed in ((125,True),(30,True),(30,False),(125,False)):
                ipc("key",code=code,pressed=pressed)
            time.sleep(.15)
        def open_menu(pair,code=273):
            before=command(pair,"status")
            click(pair[2],True,code)
            idx=10 if code==273 else 8
            wait(lambda:(v if (v:=command(pair,"status"))[idx]==before[idx]+1 else None))
            opened=command(pair,"popup 1 0")
            assert opened[0]==1 and opened[12]>0,opened
            ipc("button",code=code,pressed=False)
            after=command(pair,"status")
            assert after[idx+1]==before[idx+1]+1,after
            return after
        # An unheld explicit popup is not cancelled merely because a
        # compositor drawer temporarily owns input.
        ipc("focus",id=aid)
        unheld=open_menu(a)
        chord();chord()
        retained=command(a,"status")
        assert retained[0]==1 and retained[5]==unheld[5] and retained[12]>0,retained
        command(a,"clear")
        print("EXPLICIT_MODAL_UNHELD_POPUP_PRESERVED",flush=True)
        # A real left press is delivered to A's actual popup surface.
        # The drawer opens before the matching physical release.
        after=open_menu(a)
        x,y,w,h=windows()[aid]["rect"]
        ipc("pointer",x=x+70,y=y+70)
        wait(lambda:(v if (v:=command(a,"status"))[1]==1 else None))
        ipc("button",code=272,pressed=True)
        held=wait(lambda:(v if (v:=command(a,"status"))[8]==after[8]+1 else None))
        assert held[0]==1 and held[1]==1,held
        peer_before=command(b,"status")
        chord()
        opened_drawer=command(a,"status")
        if baseline_negative:
            assert opened_drawer[0]==1 and opened_drawer[5]==held[5],opened_drawer
        else:
            # Compositor cancellation, not a release that could activate
            # the covered popup. Only the exact old owner is retired.
            assert opened_drawer[5]==held[5]+1 and opened_drawer[1]==-1,opened_drawer
        ipc("button",code=272,pressed=False)
        time.sleep(.15)
        drawer_release=command(a,"status")
        assert drawer_release[9]==held[9],(held,drawer_release)
        assert command(b,"status")[8:12]==peer_before[8:12]
        chord()
        command(a,"clear")
        # No recovery input. Same-client ordinary menu controls remain
        # eligible even on the old compositor with stale seat state.
        for k in range(3):
            prior=command(a,"status")
            menu=open_menu(a)
            assert menu[10]==prior[10]+1 and menu[11]==prior[11]+1,menu
            command(a,"clear")
        # Both physical buttons are now up. A new popup is open, its
        # opener released. The next physical right in B must hand off.
        open_menu(a)
        old_b=command(b,"status")
        click(bid,True,273)
        recv=wait(lambda:(v if (v:=command(b,"status"))[10]==old_b[10]+1 else None))
        menu=command(b,"popup 1 0")
        ipc("button",code=273,pressed=False)
        released=command(b,"status")
        assert released[10]==old_b[10]+1 and released[11]==old_b[11]+1
        if baseline_negative:
            assert menu[5]==old_b[5]+1 and menu[12]==0,menu
            print("EXPLICIT_MODAL_BASELINE_SWALLOWED_RELEASE_CROSS_SERIAL_DENIED",recv[4],flush=True)
            command(a,"clear");command(b,"clear")
            # A physical left press/release is the old accidental recovery.
            before=command(a,"status");click(aid,True);release()
            recovered=command(a,"status")
            assert recovered[8]==before[8]+1 and recovered[9]==before[9]+1,recovered
            open_menu(a)
            old_b=command(b,"status");click(bid,True,273)
            wait(lambda:(v if (v:=command(b,"status"))[10]==old_b[10]+1 else None))
            recovered=command(b,"popup 1 0")
            ipc("button",code=273,pressed=False)
            assert recovered[0]==1 and recovered[12]>0,recovered
            print("EXPLICIT_MODAL_BASELINE_LEFT_RECOVERY_RESTORES_CROSS_RIGHT",flush=True)
        else:
            assert menu[0]==1 and menu[5]==old_b[5] and menu[12]>0,menu
            print("EXPLICIT_MODAL_HELD_RELEASE_DRAIN_CROSS_RIGHT_CONFIGURED",recv[4],flush=True)
        print("EXPLICIT_MODAL_HELD_WAYLAND_PASS",flush=True)
        sys.exit(0)
    if os.environ.get("MYWM_POPUP_TEST_OUTSIDE_HELD_CROSS") == "1":
        ipc("focus",id=aid)
        before_a=command(a,"status");before_b=command(b,"status")
        # A real second right press within the same popup owner is not an
        # outside transfer. Both buttons and matching releases must remain
        # with A, even while the first left button is held.
        click(aid,True)
        wait(lambda:(v if (v:=command(a,"status"))[8]==before_a[8]+1 else None))
        same=command(a,"popup 1 0")
        assert same[0]==1 and same[12]>0,same
        x,y,w,h=windows()[aid]["rect"]
        ipc("pointer",x=x+70,y=y+70)
        wait(lambda:(v if (v:=command(a,"status"))[1]==1 else None))
        ipc("button",code=273,pressed=True)
        own=wait(lambda:(v if (v:=command(a,"status"))[10]==before_a[10]+1 else None))
        assert own[0]==1 and own[5]==same[5],own
        ipc("button",code=273,pressed=False)
        ipc("button",code=272,pressed=False)
        released=command(a,"status")
        assert released[8:12]==[before_a[8]+1,before_a[9]+1,before_a[10]+1,before_a[11]+1],released
        assert command(b,"status")[8:12]==before_b[8:12]
        command(a,"clear")
        print("OUTSIDE_HELD_SAME_OWNER_BOTH_BUTTONS_AND_RELEASES",flush=True)
        before_a=command(a,"status");before_b=command(b,"status")
        click(aid,True)
        wait(lambda:(v if (v:=command(a,"status"))[8]==before_a[8]+1 else None))
        held=command(a,"popup 1 0")
        assert held[0]==1 and held[12]>0 and held[9]==before_a[9],held
        # A's opening left press remains held. A new right press into a
        # distinct client cannot create a fresh implicit click stream yet.
        click(bid,True,273)
        old=command(a,"status")
        assert old[5]==held[5]+1,old
        if baseline_negative:
            recv=wait(lambda:(v if (v:=command(b,"status"))[10]==before_b[10]+1 else None))
            popup=command(b,"popup 1 0")
            assert popup[5]==before_b[5]+1 and popup[12]==0,popup
        else:
            assert command(b,"status")[8:12]==before_b[8:12]
        ipc("button",code=273,pressed=False)
        right_up=command(b,"status")
        ipc("button",code=272,pressed=False)
        left_up=command(b,"status");after_a=command(a,"status")
        assert after_a[9]==before_a[9],after_a
        if baseline_negative:
            assert right_up[11]==before_b[11]+1 and left_up[9]==before_b[9]+1 and left_up[8]==before_b[8],left_up
            print("OUTSIDE_HELD_BASELINE_UNMATCHED_LEFT_RELEASE_TO_PEER",flush=True)
        else:
            assert right_up[8:12]==before_b[8:12] and left_up[8:12]==before_b[8:12],left_up
            print("OUTSIDE_HELD_DRAIN_ABSORBS_NEW_PRESS_AND_BOTH_RELEASES",flush=True)
        command(a,"clear");command(b,"clear")
        # After both physical releases, the first fresh B right press
        # must create its own actual popup, no recovery click.
        before=command(b,"status");click(bid,True,273)
        wait(lambda:(v if (v:=command(b,"status"))[10]==before[10]+1 else None))
        popup=command(b,"popup 1 0");assert popup[0]==1 and popup[12]>0,popup
        ipc("button",code=273,pressed=False)
        released=command(b,"status");assert released[11]==before[11]+1,released
        print("OUTSIDE_HELD_NEXT_FRESH_RIGHT_CONFIGURED",flush=True)
        sys.exit(0)
    if outside_right_only:
        # Distinct, actual Wayland connections. A menu owns both grabs;
        # its opening right button has been fully released. The next
        # physical press on B must dismiss A and deliver B a valid popup
        # serial through the normal implicit click route, not just a raw
        # button that B is unable to use. Compare actual wire counts and
        # B's configured+attached buffer, not a widget-only observation.
        ipc("focus",id=aid)
        before=command(a,"status")
        click(aid,True,273)
        wait(lambda:(v if (v:=command(a,"status"))[0]==0 and v[10]==before[10]+1 else None))
        opened=command(a,"popup 1 0")
        assert opened[0]==1 and opened[12]>0,opened
        ipc("button",code=273,pressed=False)
        old_a=command(a,"status");old_b=command(b,"status")
        assert old_a[10]==old_a[11] and old_a[0]==1,old_a
        click(bid,True,273)
        new_press=wait(lambda:(v if (v:=command(b,"status"))[10]==old_b[10]+1 else None))
        assert new_press[10]==old_b[10]+1 and new_press[4]!=old_b[4],(old_b,new_press)
        assert new_press[1]==0,new_press
        owner=command(b,"popup 1 0")
        retired=command(a,"status")
        assert retired[5]==old_a[5]+1 and retired[8:12]==old_a[8:12],(old_a,retired)
        if baseline_negative:
            assert owner[5]==old_b[5]+1 and owner[12]==0 and owner[0]!=1,owner
            print("OUTSIDE_RIGHT_BASELINE_DELIVERED_SERIAL_DENIED",new_press[4],flush=True)
        else:
            assert owner[0]==1 and owner[5]==old_b[5] and owner[12]>0,owner
            print("OUTSIDE_RIGHT_REAL_PEER_POPUP_CONFIGURED",new_press[4],flush=True)
        ipc("button",code=273,pressed=False)
        released=command(b,"status")
        assert released[10]==old_b[10]+1 and released[11]==old_b[11]+1,(old_b,released)
        assert command(a,"status")[8:12]==old_a[8:12]
        # A fresh ordinary click after the old popup resources retire is
        # still admitted, including with the baseline. No recovery click.
        command(a,"clear");command(b,"clear")
        before=command(b,"status")
        click(bid,True,273)
        wait(lambda:(v if (v:=command(b,"status"))[10]==before[10]+1 else None))
        control=command(b,"popup 1 0")
        assert control[0]==1 and control[12]>0 and control[10]==before[10]+1,control
        ipc("button",code=273,pressed=False)
        after=command(b,"status")
        assert after[11]==before[11]+1,after
        command(b,"clear")
        before=command(a,"status")
        click(aid,True);release()
        after=command(a,"status")
        assert after[0]==0 and after[8]==before[8]+1 and after[9]==before[9]+1,after
        print("OUTSIDE_RIGHT_RELEASE_ONCE_AND_ORDINARY_CONTROLS",flush=True)
        sys.exit(0)
    if minimize_held_only:
        # First isolate an ordinary implicit click grab (not a popup grab).
        ipc("focus",id=aid)
        before=command(a,"status")
        click(aid,True)
        held=command(a,"status")
        assert held[0]==held[1]==0 and held[2]==before[2]+1,held
        ipc("minimize",id=aid)
        hidden=command(a,"status")
        assert windows()[aid]["rect"] is None and hidden[0]==hidden[1]==-1,hidden
        assert command(b,"status")[0]==0
        # A held release must belong to neither the hidden old owner nor the
        # replacement target (which never saw its press).
        peer=command(b,"status")
        x,y,width,height=windows()[bid]["rect"]
        ipc("pointer",x=x+max(1,width//3),y=y+max(1,height//3))
        release()
        drained=command(a,"status")
        peer_after=command(b,"status")
        assert drained[6:8]==hidden[6:8],(hidden,drained)
        assert peer_after[2]==peer[2] and peer_after[7]==peer[7],(peer,peer_after)
        click(bid,True);release()
        recovered=command(b,"status")
        assert recovered[0]==recovered[1]==0
        assert recovered[2]==peer_after[2]+1 and recovered[7]==peer_after[7]+1,recovered
        print("MINIMIZE_IMPLICIT_GRAB_DRAINS_HELD_RELEASE_AND_RECOVERS",flush=True)

        # Minimizing an unrelated visible window must not cancel the
        # currently held click that belongs to the independent peer.
        ipc("focus",id=aid);wait(lambda:windows()[aid]["rect"])
        ipc("focus",id=bid)
        before=command(b,"status")
        click(bid,True)
        held=command(b,"status")
        assert held[0]==held[1]==0 and held[2]==before[2]+1,held
        ipc("minimize",id=aid)
        retained=command(b,"status")
        assert retained[0]==retained[1]==0 and retained[7]==held[7],retained
        release()
        done=command(b,"status")
        assert done[7]==held[7]+1 and done[2]==held[2],done
        print("MINIMIZE_UNRELATED_WINDOW_PRESERVES_HELD_GRAB",flush=True)

        # No physical pointer movement is necessary to retire ordinary
        # stationary focus when the hovered window disappears.
        ipc("focus",id=aid);wait(lambda:windows()[aid]["rect"])
        x,y,width,height=windows()[aid]["rect"]
        ipc("pointer",x=x+max(1,width//3),y=y+max(1,height//3))
        assert command(a,"status")[1]==0
        ipc("minimize",id=aid)
        assert command(a,"status")[1]==-1
        print("MINIMIZE_STATIONARY_POINTER_LEAVES_HIDDEN_OWNER",flush=True)
        print("MINIMIZE_HELD_GRAB_WAYLAND_PASS",flush=True)
        sys.exit(0)
    ipc("focus",id=aid);click(aid,True)
    initial=wait(lambda:(v if (v:=command(a,"status"))[0]==0 and v[4] else None))
    outer=command(a,"popup 1 0");assert outer[0]==1,outer;release()
    if not single:
        nested=command(a,"popup 2 1");assert nested[0]==2,nested
        # The role alone is destroyed. Neither wl_surface nor xdg_surface is
        # destroyed, and no new keyboard/mouse event is sent before sampling.
        outer=command(a,"destroy 2");assert outer[0]==1,outer
    root_focus=command(a,"destroy 1");assert root_focus[0]==0,root_focus
    print("ROLE_ONLY_NESTED_RESTORE",outer[0],root_focus[0],flush=True)
    # Key delivery should work on the restored root without a swallowed first key.
    before=command(a,"status")[3];ipc("input_sequence",events=[{"action":"key","code":30,"pressed":True},{"action":"key","code":30,"pressed":False}]);assert command(a,"status")[3]==before+1
    before=command(b,"status")[2];click(bid,True);release();accepted=command(b,"status");assert accepted[0]==0 and accepted[2]==before+1,accepted
    print("ROOT_KEY_AND_OTHER_CLIENT_FIRST_CLICK",flush=True)
    def grab(pair):
        command(pair,"clear")
        ipc("focus",id=pair[2]);click(pair[2],True)
        wait(lambda:command(pair,"status")[0]==0)
        assert command(pair,"popup 1 0")[0]==1
        release()
        return command(pair,"status")
    def hidden_and_peer(owner,peer,before):
        # No popup/xdg_surface/wl_surface destroy, mouse motion or key
        # precedes these observations. The compositor must send popup_done
        # and remove the hidden owner's keyboard and pointer focus itself.
        hidden=command(owner,"status")
        assert hidden[0]==hidden[1]==-1 and hidden[5]==before[5]+1,hidden
        assert command(peer,"status")[0]==0
        peer_keys=command(peer,"status")[3]
        ipc("input_sequence",events=[{"action":"key","code":30,"pressed":True},{"action":"key","code":30,"pressed":False}])
        assert command(peer,"status")[3]==peer_keys+1
        assert command(owner,"status")[3]==hidden[3],hidden

    # Destination peer is independent: a compositor workspace transition
    # must not leave the old popup consuming keyboard focus.
    c=client();cid=c[2];ipc("move_workspace",id=cid,workspace=1)
    before=grab(a)
    # Unrelated window leaves/rejoins the current workspace while the
    # popup owner remains visible. Its grab must not be dismissed.
    ipc("move_workspace",id=bid,workspace=1)
    ipc("move_workspace",id=bid,workspace=0)
    visible=command(a,"status");assert visible[0]==1 and visible[5]==before[5],visible
    ipc("workspace",workspace=1)
    if baseline_negative:
        # Demonstrate the exact old failure, not just a failed general
        # assertion or a setup crash. The old grab continues delivering an
        # actual key to a now-hidden popup and none to the visible client.
        old_owner=command(a,"status");old_peer=command(c,"status")
        assert windows()[aid]["rect"] is None and windows()[cid]["rect"] is not None
        assert old_owner[0]==1 and old_owner[5]==before[5],old_owner
        assert old_peer[0]==-1,old_peer
        ipc("input_sequence",events=[{"action":"key","code":30,"pressed":True},{"action":"key","code":30,"pressed":False}])
        assert command(a,"status")[3]==old_owner[3]+1
        assert command(c,"status")[3]==old_peer[3]
        print("BASELINE_HIDDEN_POPUP_REPRODUCED",flush=True)
        sys.exit(0)
    hidden_and_peer(a,c,before)
    ipc("workspace",workspace=0);command(a,"clear")
    print("WORKSPACE_DISMISSES_ONLY_HIDDEN_POPUP",flush=True)

    before=grab(a);ipc("minimize",id=aid);hidden_and_peer(a,b,before)
    command(a,"clear");ipc("focus",id=aid);wait(lambda:windows()[aid]["rect"])
    print("MINIMIZE_DISMISSES_HIDDEN_POPUP",flush=True)

    before=grab(a);ipc("move_workspace",id=aid,workspace=1);hidden_and_peer(a,b,before)
    command(a,"clear");ipc("move_workspace",id=aid,workspace=0)
    print("IPC_MOVE_DISMISSES_HIDDEN_POPUP",flush=True)

    # Use a separate client: after a client-driven null-buffer unmap the
    # root stays alive but is no longer a mapped toplevel.
    ipc("move_workspace",id=bid,workspace=1)
    d=client();before=grab(d);command(d,"unmap");hidden_and_peer(d,a,before)
    command(d,"clear")
    assert d[2] not in windows(),windows()
    print("NULL_UNMAP_DISMISSES_HIDDEN_POPUP",flush=True)

    ipc("move_workspace",id=bid,workspace=0)
    # A same-client, visible second toplevel must not authorize a new
    # explicit grab on its first, compositor-hidden toplevel.
    e=client();old=set(windows());command(e,"second")
    second,=wait(lambda:set(windows())-old)
    before=grab(e);ipc("move_workspace",id=e[2],workspace=1)
    ipc("focus",id=second)
    state=command(e,"status")
    assert state[0]==4 and state[5]==before[5]+1,state
    command(e,"clear")
    rejected=command(e,"popup 1 0")
    assert rejected[0]==4 and rejected[5]==state[5]+1,rejected
    command(e,"clear")
    print("HIDDEN_ROOT_CANNOT_REGRAB_FROM_VISIBLE_SAME_CLIENT",flush=True)

    # A late parent relation can hide a mapped branch as well. Keep the
    # parent on another workspace, and a separate visible recipient.
    ipc("move_workspace",id=second,workspace=2)
    ipc("move_workspace",id=bid,workspace=1)
    ipc("move_workspace",id=e[2],workspace=0)
    before=grab(e);command(e,"parent");hidden_and_peer(e,a,before)
    assert windows()[e[2]]["workspace"]==2,windows()
    command(e,"clear")
    print("LATE_TRANSIENT_PARENT_DISMISSES_HIDDEN_POPUP",flush=True)

    # Role teardown is distinct from a null buffer or wl_surface destroy.
    f=client();before=grab(f);command(f,"destroyroot");hidden_and_peer(f,a,before)
    assert f[2] not in windows(),windows()
    command(f,"clear")
    print("TOPLEVEL_ROLE_ONLY_DESTROY_RESTORES_PEER",flush=True)

    ipc("move_workspace",id=bid,workspace=0)
    grab(a)
    # Internal lock is only inside this isolated compositor's own session.
    # Popup grab must not keep focus on the previous client while locked.
    ipc("lock");locked=command(a,"status");assert locked[0]==-1 and locked[1]==-1,locked
    assert ipc("status")["locked"]
    print("LOCK_DISMISSES_POPUP_FOCUS",flush=True)
    print("POPUP_LIFECYCLE_WAYLAND_PASS",flush=True)
finally:
    for p in reversed(processes):
        if p.poll() is None:p.terminate()
    for p in reversed(processes):
        try:p.wait(timeout=3)
        except subprocess.TimeoutExpired:p.kill();p.wait()
