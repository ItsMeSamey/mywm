"""Private nested Wayland protocol fixture; never connect to the user's desktop."""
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
         XDG_DATA_HOME=str(root/"data"),XDG_CACHE_HOME=str(root/"cache"),
         DBUS_SESSION_BUS_ADDRESS=f"unix:path={runtime}/no-session-bus",DBUS_SYSTEM_BUS_ADDRESS=f"unix:path={runtime}/no-system-bus",LIBGL_ALWAYS_SOFTWARE="1",LP_NUM_THREADS="1",
         __EGL_VENDOR_LIBRARY_FILENAMES="/usr/share/glvnd/egl_vendor.d/50_mesa.json")
env.pop("DISPLAY",None);env.pop("WAYLAND_DISPLAY",None);env.pop("WAYLAND_SOCKET",None)
# Shortcut launches harmless private executables, not the user's real apps.
binpath=root/"bin";binpath.mkdir()
for program in ("myfm","dolphin"):
    p=binpath/program
    p.write_text(f'#!/bin/sh\nprintf "%s\\n" {program} > "$HOME/shortcut-{program}"\n')
    p.chmod(0o700)
env["PATH"]=str(binpath)+os.pathsep+env["PATH"]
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
    wm=launch([binary,*(["--test-isolated-domains"] if configured_focus is None and os.environ.get("MYWM_TEST_FOREIGN_DOMAINS")=="1" else [])],dict(env,WAYLAND_DISPLAY="transient-parent"),stdout=open(root/"wm.log","w"),stderr=subprocess.STDOUT)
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
    if os.environ.get("MYWM_TEST_FOREIGN_DOMAINS")=="1":
        def windows():return {w["id"]:w for w in ipc("windows")}
        def client(tag):
            p=launch([root/"client"],dict(clientenv,MYWM_TEST_FOREIGN_DOMAINS="1"),stdin=subprocess.PIPE,stdout=subprocess.PIPE,
                stderr=open(root/(tag+".err"),"w"),text=True,bufsize=1)
            q=lines(p);get(q,"READY");return p,q
        def command(client,text):
            p,q=client;p.stdin.write(text+"\n");p.stdin.flush();return get(q,"DOMAIN ")
        def window(client,i):
            known=set(windows());result=command(client,f"domain-make {i}")
            new=wait(lambda:set(windows())-known);assert len(new)==1,new
            ident=new.pop();wait(lambda:windows()[ident]["rect"] is not None)
            return ident,int(result[-1])
        a,b,c=client("parent"),client("child"),client("peer")
        aid,raw_a=window(a,0);bid,raw_b=window(b,0);cid,raw_c=window(c,0)
        assert raw_a==raw_b==raw_c,(raw_a,raw_b,raw_c)
        h0=command(a,"domain-export 0 0")[-1];h1=command(a,"domain-export 1 0")[-1];assert h0!=h1
        assert command(b,f"domain-import 0 {h0}")[-1]=="0"
        assert command(b,f"domain-import 1 {h1}")[-1]=="0"
        assert command(c,f"domain-import 0 {h0}")[-1]=="0"
        b2,_=window(b,1)
        command(b,"domain-parent 0 0");command(b,"domain-parent 0 1");command(c,"domain-parent 0 0")
        wait(lambda:all(windows()[i]["parent"]==aid for i in (bid,b2,cid)))
        print("FOREIGN_COLLIDING_IDS_DISTINCT_RELATIONSHIPS_PASS",raw_a,aid,bid,b2,cid,flush=True)
        command(b,"domain-parent 1 0");command(b,"domain-unimport 0")
        wait(lambda:windows()[b2]["parent"] is None)
        assert windows()[bid]["parent"]==aid and windows()[cid]["parent"]==aid
        command(a,"domain-unexport 0")
        wait(lambda:windows()[cid]["parent"] is None)
        assert command(c,"domain-status")[2:]==["1","0","0"]
        assert windows()[bid]["parent"]==aid
        print("FOREIGN_LATER_SAME_PARENT_RELATION_AND_EXPORT_REVOKE_PASS",flush=True)
        assert command(c,f"domain-import 1 {h1}")[-1]=="0"
        command(c,"domain-parent 1 0");wait(lambda:windows()[cid]["parent"]==aid)
        c[0].terminate();c[0].wait(timeout=3);wait(lambda:cid not in windows())
        assert windows()[bid]["parent"]==aid
        command(a,"domain-destroy 0")
        wait(lambda:aid not in windows() and windows()[bid]["parent"] is None)
        assert command(b,"domain-status")[2:]==["0","1","0"]
        other=client("stale-import");assert command(other,f"domain-import 0 {h1}")[-1]=="1"
        print("FOREIGN_TARGET_DISCONNECT_SOURCE_DESTROY_STALE_HANDLE_PASS",flush=True)
        sys.exit(0)
    ipc("input_sequence",events=[{"action":"key","code":125,"pressed":True},
        {"action":"key","code":18,"pressed":True},{"action":"key","code":18,"pressed":False},
        {"action":"key","code":125,"pressed":False}])
    wait(lambda:(home/"shortcut-myfm").is_file())
    assert not (home/"shortcut-dolphin").exists()
    print("Super+E launches MyFM",flush=True)
    def windows():return {w["id"]:w for w in ipc("windows")}
    def row(id):return windows()[id]
    c=launch([root/"client"],clientenv,stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=open(root/"client.err","w"),text=True,bufsize=1)
    q=lines(c);get(q,"READY")
    def cmd(name):
        c.stdin.write(name+"\n");c.stdin.flush();return get(q,"DONE "+name)
    def create(name):
        before=set(windows());values=cmd(name)
        new=wait(lambda:set(windows())-before);assert len(new)==1,new
        id=new.pop();w=wait(lambda:row(id) if row(id)["rect"] and row(id)["rect"][2]>0 else None)
        print(name,values,w,flush=True);return id,values,w
    def natural(values,w,size,parent,modal=False):
        assert tuple(map(int,values[2:4]))==(0,0),values
        assert int(values[6])==0,values # no tiled state
        assert int(values[4])>0 and int(values[5])>0,values # configure_bounds
        assert tuple(w["rect"][2:])==size,w
        assert w["floating"] and w["group"] is None and w["parent"]==parent and w["modal"]==modal,w
    main,values,w=create("main")
    assert not w["floating"] and w["parent"] is None and int(values[6])==4,(values,w)
    ipc("group",id=main,enabled=True)
    x,y,width,height=row(main)["rect"]
    ipc("pointer",x=x+width//2,y=y+height//2)
    pre,values,w=create("pre");natural(values,w,(320,220),main)
    # Drag a floating child over the grouped tiled main. It must stay an
    # independent float and keep its natural dimensions.
    px,py,pw,ph=w["rect"]
    ipc("input_sequence",events=[{"action":"pointer","x":px+pw//2,"y":py+ph//2},
        {"action":"key","code":125,"pressed":True},{"action":"button","code":272,"pressed":True},
        {"action":"pointer","x":x+40,"y":y+40},{"action":"button","code":272,"pressed":False},
        {"action":"key","code":125,"pressed":False}])
    moved=row(pre);assert moved["floating"] and moved["group"] is None and moved["rect"][2:]==[320,220] and moved["rect"]!=w["rect"],moved
    assert row(main)["group"] is not None,row(main)
    print("floating Super-drag preserves mode/group",moved,flush=True)
    ipc("pointer",x=x+width-40,y=y+height-40)
    cleared,values,w=create("clear-before");assert not w["floating"] and w["parent"] is None,(values,w)
    # The ordinary late window joins hovered tiled group. Its parent
    # arrives AFTER mapping; compositor must detach and send natural size.
    ipc("pointer",x=x+width-40,y=y+height-40)
    late,values,w=create("late");assert not w["floating"] and w["group"] is not None,w
    values=cmd("late-parent")
    w=wait(lambda:row(late) if row(late)["floating"] and row(late)["rect"][2:]==[360,190] else None)
    natural(values,w,(360,190),main)
    before=row(pre)["rect"];cmd("clear-pre");w=row(pre)
    assert w["parent"] is None and w["floating"] and w["group"] is None and w["rect"]==before,w
    # Detached dialogs are independent. Raising the tile underneath one
    # must not bury the float or redirect clicks meant for it.
    ipc("focus",id=main)
    assert row(main)["focused"],windows()
    ipc("input_sequence",events=[{"action":"pointer","x":x+40,"y":y+40},
        {"action":"button","code":272,"pressed":True},{"action":"button","code":272,"pressed":False}])
    assert row(pre)["focused"],windows()
    modal,values,w=create("modal");natural(values,w,(280,160),main,True)
    ipc("focus",id=main);assert row(modal)["focused"],windows()
    cmd("unset-modal");ipc("focus",id=main);assert row(main)["focused"] and not row(modal)["modal"],windows()
    orphan,values,w=create("orphan-modal");assert not w["floating"] and not w["modal"] and w["parent"] is None,w
    foreign,values,w=create("foreign");natural(values,w,(310,180),main)
    mid,values,w=create("mid");natural(values,w,(300,210),main)
    grand,values,w=create("grand");natural(values,w,(220,145),mid)
    cmd("destroy-mid");assert row(grand)["parent"]==main and row(grand)["floating"],row(grand)
    # Move the parent with its live transient children to a different
    # workspace, retaining each independent geometry and relation.
    ipc("move_workspace",id=main,workspace=1)
    assert all(row(child)["workspace"]==1 and row(child)["rect"] is None for child in (main,late,modal,foreign,grand))
    assert row(pre)["workspace"]==0, row(pre)
    ipc("workspace",workspace=1)
    assert all(row(child)["rect"] for child in (main,late,modal,foreign,grand))
    ipc("move_workspace",id=main,workspace=0);ipc("workspace",workspace=0)
    assert row(grand)["parent"]==main and row(grand)["rect"][2:]==[220,145],row(grand)
    before=set(windows());cmd("popup");assert set(windows())==before;cmd("destroy-popup")
    # A null-buffer unmap clears children rather than restoring stale links
    # when the parent comes back. Setting an unmapped parent acts as null.
    cmd("unmap-main");wait(lambda: main not in windows())
    for child in (late,modal,foreign,grand):assert row(child)["parent"] is None and row(child)["floating"],row(child)
    unmapped,values,w=create("unmapped-parent");assert w["parent"] is None and not w["floating"],w
    cmd("remap-main");wait(lambda:main in windows() and row(main)["rect"][2]>0)
    for child in (late,modal,foreign,grand):assert row(child)["parent"] is None,row(child)
    cmd("late-parent");assert row(late)["parent"]==main,row(late)
    cmd("destroy-main");wait(lambda:main not in windows())
    assert row(late)["parent"] is None and row(late)["floating"] and row(late)["rect"][2:]==[360,190],row(late)
    c.stdin.write("quit\n");c.stdin.flush();c.wait(timeout=3);assert c.returncode==0
    wait(lambda:not windows())
    def fresh_client():
        proc=launch([root/"client"],clientenv,stdin=subprocess.PIPE,stdout=subprocess.PIPE,
                    stderr=open(root/"family-client.err","a"),text=True,bufsize=1)
        output=lines(proc);get(output,"READY")
        return proc,output
    def close_client():
        c.stdin.write("quit\n");c.stdin.flush();c.wait(timeout=3);assert c.returncode==0
        wait(lambda:not windows())
    # Reparent a mapped subtree from an inactive workspace. Descendants
    # retain their natural size, move with the branch (not unrelated tiles)
    # and a modal descendant is again eligible for keyboard focus.
    c,q=fresh_client()
    main,values,w=create("main")
    late,values,w=create("late")
    child,values,w=create("late-child");natural(values,w,(250,150),late,True)
    ipc("move_workspace",id=late,workspace=1)
    assert row(late)["workspace"]==row(child)["workspace"]==1
    assert row(late)["rect"] is None and row(child)["rect"] is None
    values=cmd("late-parent")
    w=wait(lambda:row(late) if row(late)["rect"] and row(late)["rect"][2:]==[360,190] and row(late)["parent"]==main else None)
    natural(values,w,(360,190),main)
    assert row(child)["workspace"]==0 and row(child)["rect"][2:]==[250,150] and row(child)["parent"]==late
    ipc("focus",id=main)
    assert row(child)["focused"] and not row(main)["focused"],windows()
    print("late parent relocates descendants and restores modal eligibility",flush=True)
    # Conversely move the currently focused branch beneath a hidden parent.
    # No keyboard focus can remain on the hidden child.
    cmd("late-clear")
    ipc("move_workspace",id=main,workspace=1)
    assert row(late)["workspace"]==row(child)["workspace"]==0
    ipc("focus",id=late);assert row(child)["focused"]
    cmd("late-parent")
    assert all(row(id)["workspace"]==1 and row(id)["rect"] is None and not row(id)["focused"] for id in (main,late,child)),windows()
    ipc("workspace",workspace=1)
    ipc("focus",id=main);assert row(child)["focused"],windows()
    # A minimized new parent hides the subtree; activating it restores
    # the family and the modal. Explicitly clear the old relationship first.
    cmd("late-clear")
    ipc("minimize",id=main)
    assert row(main)["rect"] is None and row(late)["rect"] and row(child)["rect"]
    ipc("focus",id=late);assert row(child)["focused"]
    cmd("late-parent")
    assert all(row(id)["rect"] is None and not row(id)["focused"] for id in (main,late,child)),windows()
    ipc("focus",id=main)
    assert all(row(id)["rect"] for id in (main,late,child)) and row(child)["focused"],windows()
    print("late parent hides/remaps complete family, no hidden keyboard focus",flush=True)
    close_client()
    ipc("workspace",workspace=0)

    # Actual compositor capture proves the late natural-size remap does
    # not put an ancestor above an existing nonmodal descendant. Keep
    # focus on A so a focus-change callback cannot hide a wrong z-order.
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
    c,q=fresh_client()
    main,values,w=create("main")
    late,values,w=create("late")
    child,values,w=create("late-child-normal");natural(values,w,(600,400),late)
    ipc("geometry",id=child,x=240,y=120,width=600,height=400)
    ax,ay,aw,ah=row(main)["rect"]
    ipc("pointer",x=ax+15,y=ay+15);ipc("focus",id=main)
    assert row(main)["focused"],windows()
    values=cmd("late-parent")
    w=wait(lambda:row(late) if row(late)["rect"] and row(late)["rect"][2:]==[360,190] and row(late)["parent"]==main else None)
    natural(values,w,(360,190),main)
    bx,by,bw,bh=row(late)["rect"];cx,cy,cw,ch=row(child)["rect"]
    l,t=max(bx,cx),max(by,cy);r,b=min(bx+bw,cx+cw),min(by+bh,cy+ch)
    assert r-l>20 and b-t>20 and row(main)["focused"],windows()
    capture=ipc("screenshot")["capture_id"]
    shot=wait(lambda:ipc("screenshot_result",capture_id=capture).get("path"))
    path=pathlib.Path(shot).resolve();assert path.is_relative_to(root.resolve()),path
    rgb=png_rgb(path,(l+r)//2,(t+b)//2)
    assert rgb[1]>rgb[0]+70,rgb
    print("late ancestor remains beneath nonmodal descendant, captured RGB",rgb,flush=True)
    close_client()
    # The native Qt Wayland adapter must declare the same transient role.
    qt=launch([root/"qt-client"],dict(clientenv,QT_QPA_PLATFORM="wayland"),stdout=subprocess.PIPE,stderr=open(root/"qt.err","w"),text=True,bufsize=1)
    qt_lines=lines(qt)
    ready=get(qt_lines,"QT_READY",8)
    rows=wait(lambda:windows() if len(windows())==2 and all(w["rect"] for w in windows().values()) else None)
    dialog=next(w for w in rows.values() if w["parent"] is not None)
    assert dialog["floating"] and dialog["group"] is None and dialog["rect"][2:]==list(map(int,ready[1:])),(ready,dialog)
    assert 250<=dialog["rect"][2]<=450 and 120<=dialog["rect"][3]<=300,dialog
    print("native Qt dialog natural geometry",dialog,flush=True)
    file_ready=get(qt_lines,"QT_FILE_READY",8)
    file_rows=wait(lambda:windows() if len(windows())==2 and all(w["rect"] for w in windows().values()) else None)
    file_dialog=next(w for w in file_rows.values() if w["parent"] is not None)
    assert file_dialog["floating"] and file_dialog["group"] is None and file_dialog["rect"][2:]==list(map(int,file_ready[1:])),(file_ready,file_dialog)
    assert file_dialog["rect"][2]<1280 and file_dialog["rect"][3]<720,file_dialog
    print("native Qt file chooser natural geometry",file_dialog,flush=True)
    print("TRANSIENT_WAYLAND_PASS",flush=True)
finally:
    for p in reversed(processes):
        if p.poll() is None:p.terminate()
    for p in reversed(processes):
        try:p.wait(timeout=3)
        except subprocess.TimeoutExpired:p.kill();p.wait()
