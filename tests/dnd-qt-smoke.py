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
release_isolated=os.getenv("MYWM_DND_TEST_ISOLATED_RELEASE")=="1"
if release_isolated:
    assert os.getenv("MYWM_DND_TEST_WORKSPACE_ONLY")=="1"
    config=root/"config"/"mywm";config.mkdir(mode=0o700)
    (config/"focus.conf").write_text("retain_workspace_focus = true\n")
try:
    # The only portal is the exact private bus and document mount from
    # the ordinary-user outer orchestrator. Child cannot access /dev/fuse.
    assert os.environ.get("MYWM_DND_HOST_PORTAL")=="1"
    assert os.environ.get("DBUS_SESSION_BUS_ADDRESS")==env["DBUS_SESSION_BUS_ADDRESS"]
    assert os.environ["MYWM_DND_PARENT_MOUNT_NS"]!=os.readlink("/proc/self/ns/mnt")
    assert (runtime/"bus").is_socket() and os.path.ismount(runtime/"doc")
    mounts=[]
    for line in pathlib.Path("/proc/self/mountinfo").read_text().splitlines():
        left,right=line.split(" - ",1)
        fields=left.split()
        if fields[4]==str(runtime/"doc"):
            mounts.append((fields[2],fields[3],right.split()))
    expected=(os.environ["MYWM_DND_EXPECT_DEVICE"],os.environ["MYWM_DND_EXPECT_ROOT"])
    # Recursive root/work binds and the explicit document bind can stack
    # multiple views of the SAME private filesystem at this exact path.
    # Every view must identify the verified outer FUSE instance; separately
    # verify the device of the actual visible mount.
    assert mounts and all((device,mount_root)==expected and f[0:2]==["fuse.portal","portal"]
                          and f"user_id={os.getuid()}" in f[2].split(",") for device,mount_root,f in mounts),mounts
    visible=os.stat(runtime/"doc").st_dev
    assert f"{os.major(visible)}:{os.minor(visible)}"==expected[0]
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
    if release_isolated:assert not (runtime/f"mywm-{display}.stats").exists()
    else:wait(lambda:(runtime/f"mywm-{display}.stats").is_socket())
    def wait_drag(before):
        if not release_isolated:
            wait(lambda:(v if (v:=stats())["drags"]==before+1 and v["drag_active"] else None))

    payload=root/"payload.txt";payload.write_text("private dnd fixture\n")
    qt_env=dict(clientenv,QT_QPA_PLATFORM="wayland",QT_QPA_PLATFORMTHEME="",QT_STYLE_OVERRIDE="",WAYLAND_DEBUG="client")
    qt_env.pop("MYWM_QT_THEME_DEFAULT",None)
    def client(kind,action,label=None,source_path=payload,destination=None):
        old=set(windows())
        args=[root/"client",kind,source_path,action]
        if destination is not None:args.append(destination)
        p=launch(args,qt_env,stdout=subprocess.PIPE,
                 stderr=open(root/f"{label or kind+'-'+action}.err","w"),text=True,bufsize=1)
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
    if os.environ.get("MYWM_DND_TEST_STALE_START_ONLY")=="1":
        # A separate genuine protocol negative: deliberately delay the
        # fixture source immediately before QDrag::exec, release the real
        # compositor button, then allow the exact stale client request.
        # No fabricated pointer serial, compositor state or result.
        gate=root/"stale-start-gate";gate.mkdir(mode=0o700)
        source=client("source","copy","stale-start-source",payload,gate)
        target=client("target","copy","stale-start-target")
        sid,tid=source[2],target[2]
        sx,sy=center(sid);tx,ty=center(tid)
        assert (sx,sy)!=(tx,ty) and payload.read_bytes()==b"private dnd fixture\n"
        source_log=root/"stale-start-source.err";target_log=root/"stale-start-target.err"
        before=stats()["drags"];assert not stats()["drag_active"]
        held=False;times={}
        try:
            move(sx,sy);times["press_ns"]=time.monotonic_ns();button(True);held=True
            expect(source[1],"PRESS")
            move(sx+18,sy);expect(source[1],"GATE")
            assert (gate/"ready").read_bytes()==b"start-queued\n"
            times["gate_ready_ns"]=time.monotonic_ns()
            wire=source_log.read_text(errors="replace")
            presses=re.findall(r'wl_pointer[#@]\d+\.button\((\d+), \d+, 272, 1\)',wire)
            assert presses and not re.search(r'wl_data_device[#@]\d+\.start_drag\(',wire)
            press_serial=presses[-1]
            assert stats()["drags"]==before and not stats()["drag_active"]
            # Existing button IPC responds after real compositor input
            # dispatch. Source event loop is still blocked at the gate.
            # Thus the native grab is retired before any new start request,
            # independently of when Qt writes its queued release log.
            times["release_begin_ns"]=time.monotonic_ns()
            button(False);held=False
            times["release_ack_ns"]=time.monotonic_ns()
            assert stats()["drags"]==before and not stats()["drag_active"]
            pending=gate/"release.pending";released=gate/"released"
            with pending.open("xb") as signal:signal.write(b"button-released\n")
            assert not released.exists()
            times["gate_release_begin_ns"]=time.monotonic_ns()
            pending.rename(released) # complete receipt becomes visible atomically
            times["gate_release_done_ns"]=time.monotonic_ns()
            expect(source[1],"START");times["client_start_received_ns"]=time.monotonic_ns()
            expect(source[1],"RESULT",0);times["client_result_ns"]=time.monotonic_ns()
            assert list(times.values())==sorted(times.values())
            # A local-only Qt refusal is useful diagnostic evidence but
            # NOT an actual compositor rejection. Require the specific
            # real stale wire request, fresh v3+ source, exact cancel and
            # genuine physical release event in the source trace.
            wire=source_log.read_text(errors="replace")
            starts=list(re.finditer(r'wl_data_device[#@]\d+\.start_drag\(wl_data_source([#@]\d+), wl_surface[#@]\d+, wl_surface[#@]\d+, (\d+)\)',wire))
            assert len(starts)==1,("stale compositor start not exercised",wire[-3000:])
            start=starts[0];source_number,serial=start.groups()
            assert serial==press_serial,("not the actual stale press serial",serial,press_serial)
            source_ref=re.escape("wl_data_source"+source_number)
            creates=list(re.finditer(r'wl_data_device_manager([#@]\d+)\.create_data_source\(new id '+source_ref+r'\)',wire[:start.start()]))
            assert len(creates)==1
            manager_ref=re.escape(creates[0].group(1))
            binds=re.findall(r'wl_registry[#@]\d+\.bind\(\d+, "wl_data_device_manager", (\d+), new id (?:\[unknown\]|wl_data_device_manager)'+manager_ref+r'\)',wire[:creates[0].start()])
            assert len(binds)==1 and int(binds[0])>=3,(binds,manager_ref)
            submitted=wire[creates[0].end():start.start()]
            assert re.search(source_ref+r'\.set_actions\(3\)',submitted)
            assert re.search(source_ref+r'\.offer\("text/uri-list"\)',submitted)
            assert not re.search(source_ref+r'\.destroy\(',submitted)
            assert not re.search(r'wl_data_device[#@]\d+\.set_selection\('+source_ref+r',',wire[:start.start()])
            tail=wire[start.end():]
            cancelled=list(re.finditer(source_ref+r'\.cancelled\(\)',tail))
            assert len(cancelled)==1 and not re.search(source_ref+r'\.destroy\(',tail[:cancelled[0].start()])
            assert not re.search(source_ref+r'\.(?:dnd_finished|dnd_drop_performed)\(',tail)
            assert not re.search(source_ref+r'\.action\([123]\)',tail)
            # Physical release may be dispatched to Qt only when it
            # unblocks; the synchronous driver release receipt above is
            # the ordering proof, not the client log's processing time.
            wait(lambda:re.search(r'wl_pointer[#@]\d+\.button\(\d+, \d+, 272, 0\)',source_log.read_text(errors="replace")))
            move(tx,ty);time.sleep(.25)
            assert stats()["drags"]==before and not stats()["drag_active"]
            assert not re.search(r'wl_data_device[#@]\d+\.(?:enter|drop)\(',target_log.read_text(errors="replace"))
            try:
                unexpected=target[1].get(timeout=.2)
            except queue.Empty:
                pass
            else:raise AssertionError(("stale drag reached target",unexpected))
            assert payload.read_bytes()==b"private dnd fixture\n"
            print("STALE_NATIVE_RELEASE_GATE_TIMING",json.dumps(times,sort_keys=True),flush=True)
            print("STALE_NATIVE_FRESH_V3_START_CANCELLED_PASS no admission, no target, IgnoreAction",flush=True)
        finally:
            if held:button(False)
        sys.exit(0)
    if os.environ.get("MYWM_DND_TEST_WORKSPACE_ONLY")=="1":
        # Setup/membership may use the normal private IPC. Once a physical
        # button is held, workspace change is exclusively a real shortcut.
        def key(code,pressed):ipc("key",code=code,pressed=pressed)
        def shortcut(code,super_already=False):
            if not super_already:key(125,True)
            try:
                key(code,True);key(code,False)
            finally:
                if not super_already:key(125,False)
        def active(bank,slot):
            state=ipc("status")
            return state["bank"]==bank and state["slot"]==slot and not state["locked"]
        def members(specs):
            snapshot=windows()
            for wid,bank,slot,visible in specs:
                row=snapshot.get(wid)
                if not row or (row["bank"],row["slot"])!=(bank,slot) or bool(row["rect"])!=visible:
                    return None
            return snapshot
        def setup(bank,slot):
            ipc("workspace",bank=bank,slot=slot)
            wait(lambda:active(bank,slot))
        def visible_center(w,bank,slot):
            row=wait(lambda:members(((w,bank,slot,True),)))[w]
            x,y,width,height=row["rect"]
            assert width>50 and height>50,row
            return x+width//2,y+height//2
        def raw(label):return (root/f"{label}.err").read_text(errors="replace")
        def live_offer(label,action=1):
            # Multi-offer aware: only the current data-device enter/serial
            # after its last leave, and its own current accept/actions.
            body=raw(label)
            events=list(re.finditer(r'wl_data_device[#@]\d+\.(?:enter\((\d+),[^\n]*?wl_data_offer([#@]\d+)\)|leave\(\))',body))
            if not events or events[-1].group(1) is None:return None
            enter=events[-1];serial,number=enter.group(1),enter.group(2)
            offer=re.escape("wl_data_offer"+number);tail=body[enter.end():]
            accepted=re.findall(offer+r'\.accept\((\d+), (nil|"[^"]+")\)',tail)
            actions=re.findall(offer+r'\.set_actions\((\d+), (\d+)\)',tail)
            chosen=re.findall(offer+r'\.action\((\d+)\)',tail)
            if not (accepted and accepted[-1] in ((serial,'"text/uri-list"'),(serial,'"application/vnd.portal.filetransfer"')) and
                actions and int(actions[-1][0])&action and int(actions[-1][1])==action and chosen and int(chosen[-1])==action):
                return None
            return serial,number,enter.start()
        def left_after(label,receipt):
            tail=raw(label)[receipt[2]:]
            return re.search(r'wl_data_device[#@]\d+\.leave\(\)',tail) is not None
        def source_start(label):
            body=raw(label)
            starts=list(re.finditer(r'wl_data_device[#@]\d+\.start_drag\(wl_data_source([#@]\d+),',body))
            if len(starts)!=1:return None
            start=starts[0];source=re.escape("wl_data_source"+start.group(1))
            actions=list(re.finditer(source+r'\.set_actions\(3\)',body[:start.start()]))
            if not actions:return None
            if re.search(source+r'\.destroy\(',body[actions[-1].end():start.start()]):return None
            return start.group(1),start.start()
        def wire_finish(source_label,target_label,receipt,source_receipt):
            source_wire,target_wire=raw(source_label),raw(target_label)
            source=re.escape("wl_data_source"+source_receipt[0])
            if source_start(source_label)!=source_receipt:return False
            source_tail=source_wire[source_receipt[1]:]
            done=list(re.finditer(source+r'\.dnd_finished\(\)',source_tail))
            if len(done)!=1 or re.search(source+r'\.destroy\(',source_tail[:done[0].start()]):return False
            tail=target_wire[receipt[2]:]
            offer=re.escape("wl_data_offer"+receipt[1])
            enter=re.match(r'wl_data_device[#@]\d+\.enter\('+re.escape(receipt[0])+r',[^\n]*?'+offer+r'\)',tail)
            if enter is None:return False
            # The captured offer must remain the live target throughout
            # actual Drop and Finish. Do not credit a numeric-ID reuse or
            # a replacement enter after physical release.
            after_enter=tail[enter.end():]
            drops=list(re.finditer(r'wl_data_device[#@]\d+\.drop\(\)',after_enter))
            finishes=list(re.finditer(offer+r'\.finish\(\)',after_enter))
            if len(drops)!=1 or len(finishes)!=1 or drops[0].end()>finishes[0].start():return False
            before_drop=after_enter[:drops[0].start()]
            until_finish=after_enter[:finishes[0].start()]
            if re.search(r'wl_data_device[#@]\d+\.(?:enter|leave)\(',before_drop):return False
            # A compositor may send a final leave after Drop while the
            # accepted offer is still being read; it is not a replacement.
            if re.search(r'wl_data_device[#@]\d+\.enter\(',until_finish):return False
            if re.search(offer+r'\.destroy\(',until_finish):return False
            if re.search(r'wl_data_device[#@]\d+\.data_offer\([^\n]*?'+offer+r'\)',until_finish):return False
            return True
        def absent_output(path):
            return not path.exists() and not path.is_symlink()
        def one_file_case(label,sbank,sslot,dbank,dslot,terminal="drop",action=1):
            kind="copy" if action==1 else "move"
            src=root/f"{label}-payload.txt";old_path=root/f"{label}-old-copy";new_path=root/f"{label}-new-copy"
            body=(f"private unique workspace drag: {label}\n").encode()
            src.write_bytes(body)
            setup(sbank,sslot)
            source=client("source",kind,label+"-source",src)
            old_target=client("target",kind,label+"-old",src,old_path)
            sid,oid=source[2],old_target[2]
            setup(dbank,dslot)
            target=client("target",kind,label+"-target",src,new_path)
            tid=target[2]
            setup(sbank,sslot)
            # The last visit to the receiving bank supplies the exact
            # remembered index for the real Super+S shortcut below.
            wait(lambda:members(((sid,sbank,sslot,True),(oid,sbank,sslot,True),(tid,dbank,dslot,False))))
            sx,sy=visible_center(sid,sbank,sslot);ox,oy=visible_center(oid,sbank,sslot)
            assert (sx,sy)!=(ox,oy)
            before=None if release_isolated else stats()["drags"]
            move(sx,sy);button(True);held=True
            try:
                expect(source[1],"PRESS")
                move(sx+18,sy);expect(source[1],"START");wait_drag(before)
                move(ox,oy);expect(old_target[1],"ENTER",action)
                old_offer=wait(lambda:live_offer(label+"-old",action))
                source_receipt=wait(lambda:source_start(label+"-source"))
                assert absent_output(old_path) and absent_output(new_path)
                shortcut(31 if sbank!=dbank else dslot+1)
                wait(lambda:active(dbank,dslot))
                wait(lambda:members(((sid,sbank,sslot,False),(oid,sbank,sslot,False),(tid,dbank,dslot,True))))
                wait(lambda:left_after(label+"-old",old_offer))
                assert source[0].poll() is None
                if not release_isolated:assert stats()["drag_active"] and stats()["drags"]==before+1
                assert not re.search(r'wl_data_device[#@]\d+\.drop\(\)',raw(label+"-old")) and absent_output(old_path)
                tx,ty=visible_center(tid,dbank,dslot);move(tx,ty)
                expect(target[1],"ENTER",action)
                new_offer=wait(lambda:live_offer(label+"-target",action))
                if not release_isolated:assert stats()["drag_active"] and stats()["drags"]==before+1
                assert absent_output(new_path) and src.read_bytes()==body
                if terminal=="drop":
                    # Capture the *latest* confirmed live generation at
                    # the release boundary, not an earlier reused ID.
                    new_offer=live_offer(label+"-target",action)
                    assert new_offer and source_start(label+"-source")==source_receipt
                    button(False);held=False
                    # Qt may reenter once during workspace geometry change;
                    # terminal queue must still contain exactly one DROP
                    # for this same operation, on the current visible target.
                    until=time.monotonic()+6
                    while True:
                        left=until-time.monotonic();assert left>0,"missing target DROP"
                        event=target[1].get(timeout=left)
                        if event==f"ENTER {action}":continue
                        assert event==f"DROP {action}",event;break
                    expect(source[1],"RESULT",action)
                    wait(lambda:wire_finish(label+"-source",label+"-target",new_offer,source_receipt))
                    if release_isolated:
                        offer=re.escape("wl_data_offer"+new_offer[1])
                        target_tail=raw(label+"-target")[new_offer[2]:]
                        source_ref=re.escape("wl_data_source"+source_receipt[0])
                        source_tail=raw(label+"-source")[source_receipt[1]:]
                        assert re.search(offer+r'\.receive\("application/vnd.portal.filetransfer",',target_tail),"actual document portal receive not exercised"
                        assert re.search(source_ref+r'\.send\("application/vnd.portal.filetransfer",',source_tail),"actual document portal source not exercised"
                    assert new_path.read_bytes()==body
                elif terminal=="cancel":
                    key(1,True);key(1,False);button(False);held=False
                    expect(source[1],"RESULT",0)
                else:
                    assert terminal=="disconnect"
                    stop_client(source[0])
                    if release_isolated:wait(lambda:left_after(label+"-target",new_offer))
                    else:wait(lambda:not stats()["drag_active"])
                    button(False);held=False
                if not release_isolated:
                    wait(lambda:not stats()["drag_active"])
                    assert stats()["drags"]==before+1
                assert src.read_bytes()==body and absent_output(old_path)
                if release_isolated and terminal=="cancel":
                    ref=re.escape("wl_data_source"+source_receipt[0])
                    tail=raw(label+"-source")[source_receipt[1]:]
                    assert len(re.findall(ref+r'\.cancelled\(\)',tail))==1 and not re.search(ref+r'\.dnd_finished\(\)',tail)
                assert not re.search(r'wl_data_device[#@]\d+\.drop\(\)',raw(label+"-old"))
                assert source_start(label+"-source")==source_receipt
                if terminal!="drop":
                    # Allow terminal client dispatch before crediting the
                    # negative. Do not kill the target to manufacture no drop.
                    time.sleep(.2)
                    assert absent_output(new_path)
                    assert not re.search(r'wl_data_device[#@]\d+\.drop\(\)',raw(label+"-target"))
                else:
                    # Same offer must have one actual terminal Drop, not a
                    # synthetic success obtained after a source restart.
                    assert len(re.findall(r'wl_data_device[#@]\d+\.drop\(\)',raw(label+"-target")))==1
                print(f"WORKSPACE_DND_FILE_{terminal.upper()}_PASS {label} {sbank}:{sslot}->{dbank}:{dslot} old-leave new-exact-offer same-source",flush=True)
            finally:
                if held:
                    key(1,True);key(1,False);button(False)
                for client_info in (source,old_target,target):
                    if client_info[0].poll() is None:stop_client(client_info[0])
                wait(lambda:all(w not in windows() for w in (sid,oid,tid)))
        for source_bank,source_slot,dest_bank,dest_slot in (
            ("normal",1,"normal",2),("normal",2,"normal",1),
            ("special",1,"special",2),("special",2,"special",1),
            ("normal",2,"special",1),("special",1,"normal",2)):
            label=f"{source_bank}{source_slot}-{dest_bank}{dest_slot}"
            one_file_case(label,source_bank,source_slot,dest_bank,dest_slot)
        if release_isolated:
            one_file_case("move-across","normal",2,"special",1,action=2)
        one_file_case("cancel-across","normal",2,"special",1,"cancel")
        one_file_case("disconnect-across","special",1,"normal",2,"disconnect")
        print("WORKSPACE_DND_QT_FILE_MATRIX_PASS",flush=True)

        # An independent real Super-left window move, not a client file
        # drag. Seed distinct workspace members only in setup; after the
        # left press all workspace changes use the actual held shortcut.
        setup("normal",2)
        mover=client("target","copy","window-mover")
        unrelated=client("target","copy","window-unrelated")
        mid,uid=mover[2],unrelated[2]
        setup("special",2)
        special2=client("target","copy","window-special2")
        setup("special",1)
        special1=client("target","copy","window-special1")
        setup("normal",2)
        s1,s2=special1[2],special2[2]
        ipc("geometry",id=mid,x=120,y=160,width=320,height=220)
        ipc("focus",id=mid)
        settled=[None,None]
        def settled_mover():
            snapshot=members(((mid,"normal",2,True),(uid,"normal",2,True),
                (s1,"special",1,False),(s2,"special",2,False)))
            current=snapshot[mid]["rect"] if snapshot and snapshot[mid]["floating"] and snapshot[mid]["focused"] else None
            now=time.monotonic()
            if current!=settled[0] or current is None:
                settled[:]=[current,now];return None
            return snapshot if now-settled[1]>=.20 else None
        snapshot=wait(settled_mover)
        start=snapshot[mid]["rect"]
        assert snapshot[mid]["floating"] and snapshot[mid]["focused"],snapshot[mid]
        sx,sy=start[0]+start[2]//2,start[1]+start[3]//2
        delta=(36,22);before=None if release_isolated else stats()["drags"]
        held=False;super_held=False
        try:
            move(sx,sy);key(125,True);super_held=True
            button(True);held=True
            move(sx+delta[0],sy+delta[1])
            expected=[start[0]+delta[0],start[1]+delta[1],*start[2:]]
            wait(lambda:windows().get(mid,{}).get("rect")==expected)
            for bank,slot,code in (("special",1,31),("special",2,3),("normal",2,31)):
                shortcut(code,super_already=True)
                wait(lambda:active(bank,slot))
                snapshot=wait(lambda:members(((mid,bank,slot,True),
                    (uid,"normal",2,bank=="normal"),(s1,"special",1,bank=="special" and slot==1),
                    (s2,"special",2,bank=="special" and slot==2))))
                assert snapshot[mid]["rect"]==expected and snapshot[mid]["floating"],snapshot[mid]
                if not release_isolated:assert not stats()["drag_active"] and stats()["drags"]==before
                # A further real motion proves the original window-move
                # grab still owns the same cursor offset after the switch.
                delta=(delta[0]+12,delta[1]+8)
                move(sx+delta[0],sy+delta[1])
                expected=[start[0]+delta[0],start[1]+delta[1],*start[2:]]
                wait(lambda:windows().get(mid,{}).get("rect")==expected)
            button(False);held=False
            key(125,False);super_held=False
            move(sx+delta[0]+12,sy+delta[1]+8);time.sleep(.2)
            assert active("normal",2)
            snapshot=windows();assert snapshot[mid]["rect"]==expected and snapshot[mid]["floating"]
            assert snapshot[uid]["bank"]=="normal" and snapshot[uid]["slot"]==2
            if not release_isolated:assert not stats()["drag_active"] and stats()["drags"]==before
            assert not re.search(r'wl_data_device[#@]\d+\.start_drag\(',raw("window-mover"))
            print("WORKSPACE_DND_WINDOW_RELOCATION_PASS same-window real Super-left across special slots and remembered normal2, release retired",flush=True)
        finally:
            if held:button(False)
            if super_held:key(125,False)
            for info in (mover,unrelated,special1,special2):
                if info[0].poll() is None:stop_client(info[0])
            wait(lambda:all(w not in windows() for w in (mid,uid,s1,s2)))
        # This native DnD fixture does not establish an actual PipeWire
        # capture session. The existing real Share producer/receiver
        # sentinel boundary remains the separate acceptance prerequisite.
        print("WORKSPACE_DND_CAPTURE_NOT_EXERCISED_USE_SHARE_PIPEWIRE_BOUNDARY_SEPARATELY",flush=True)
        print("WORKSPACE_DND_QT_PASS",flush=True)
        sys.exit(0)
    if os.environ.get("MYWM_DND_TEST_MINIMIZE_TARGET_ONLY")=="1":
        source=client("source","copy","minimize-source")
        target=client("target","copy","minimize-target")
        peer=client("target","copy","minimize-peer")
        sid,tid,pid=source[2],target[2],peer[2]
        sx,sy=center(sid);tx,ty=center(tid)
        assert len({center(w) for w in (sid,tid,pid)})==3,windows()
        before=stats()["drags"]
        move(sx,sy);button(True);expect(source[1],"PRESS")
        move(sx+18,sy);expect(source[1],"START");wait_drag(before)
        move(tx,ty);expect(target[1],"ENTER",1)
        trace=root/"minimize-target.err"
        def events(name):
            return len(re.findall(r"wl_data_device#\d+\."+name+r"\(",trace.read_text(errors="replace")))
        wait(lambda:events("enter")>0)
        # Give the real client's accept/set_actions a dispatch opportunity,
        # then require an actual wire leave before another input event.
        time.sleep(.15)
        left=events("leave")
        ipc("minimize",id=tid)
        wait(lambda:events("leave")>left)
        assert windows()[tid]["rect"] is None and stats()["drag_active"]
        print("MINIMIZE_DND_TARGET_LEAVES_WITHOUT_INPUT",flush=True)
        # The original source stays active and can deliver the exact same
        # offered URL/bytes to the newly retiled independent peer.
        move(*center(pid));expect(peer[1],"ENTER",1);time.sleep(.15)
        button(False);expect(peer[1],"DROP",1);expect(source[1],"RESULT",1)
        assert not stats()["drag_active"]
        try:
            unexpected=target[1].get(timeout=.25)
        except queue.Empty:
            pass
        else:
            raise AssertionError(("unexpected hidden target event",unexpected))
        print("MINIMIZE_DND_SOURCE_RETARGETS_VISIBLE_PEER",flush=True)
        print("MINIMIZE_DND_TARGET_WAYLAND_PASS",flush=True)
        sys.exit(0)
    if os.environ.get("MYWM_DND_TEST_FIRST_CROSS_ONLY")=="1":
        source=client("source","copy","first-cross-source")
        target=client("target","copy","first-cross-target")
        sx,sy=center(source[2]);tx,ty=center(target[2])
        assert abs(sx-tx)+abs(sy-ty)>48,windows()
        before=stats()["drags"]
        move(sx,sy);button(True);expect(source[1],"PRESS")
        held=True
        try:
            # This one motion crosses the real surface boundary while the
            # source's implicit press grab holds. QDrag starts from that
            # actual Qt mouse motion; do not nudge the target afterward.
            move(tx,ty);expect(source[1],"START");wait_drag(before)
            expect(target[1],"ENTER",1)
            # The offer must reach and be accepted by the independent Qt
            # target BEFORE release, not on the release re-hit-test.
            trace=root/"first-cross-target.err"
            def accepted():
                raw=trace.read_text(errors="replace")
                enters=re.findall(r'wl_data_device#\d+\.enter\([^\n]*wl_data_offer#(\d+)\)',raw)
                if len(enters)!=1:return False
                offer=re.escape("wl_data_offer#"+enters[0])
                # Match the exact receiver offer, not a previous clipboard
                # offer or arbitrary action. Copy may be one of several
                # supported actions; the target can legitimately use the
                # portal URI alias or plain text/uri-list.
                accepted=re.findall(offer+r'\.accept\(\d+, (nil|"[^"]+")\)',raw)
                actions=re.findall(offer+r'\.set_actions\((\d+), (\d+)\)',raw)
                chosen=re.findall(offer+r'\.action\((\d+)\)',raw)
                return bool(accepted and accepted[-1] in ('"text/uri-list"', '"application/vnd.portal.filetransfer"')
                    and actions and int(actions[-1][0])&1 and int(actions[-1][1])==1
                    and chosen and int(chosen[-1])==1)
            wait(accepted)
            assert stats()["drag_active"] and center(target[2])==(tx,ty)
            print("FIRST_CROSS_TARGET_ACCEPTED_BEFORE_RELEASE_NO_NUDGE",flush=True)
            button(False);held=False
            expect(target[1],"DROP",1);expect(source[1],"RESULT",1)
            assert not stats()["drag_active"]
            print("FIRST_CROSS_NATIVE_QT_URI_AND_BYTES_PASS",flush=True)
        finally:
            if held:
                for pressed in (True,False):
                    ipc("key",code=1,pressed=pressed)
                button(False)
        sys.exit(0)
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
    def escape():
        ipc("key",code=1,pressed=True)
        ipc("key",code=1,pressed=False)
    def no_drop(label):
        try:
            unexpected=target[1].get(timeout=.25)
        except queue.Empty:
            pass
        else:
            raise AssertionError((label,unexpected))
    # Escape must win even when release immediately follows it, before
    # the source can process or send a Wayland destruction request.
    begin_drag();escape();button(False)
    expect(source[1],"RESULT",0)
    assert not stats()["drag_active"]
    no_drop("unexpected drop after Escape")
    # Also exercise the cancellation drain while the physical button is
    # still down. A source may disappear before its user releases it.
    begin_drag();escape()
    expect(source[1],"RESULT",0)
    assert not stats()["drag_active"]
    move(tx-8,ty)
    button(False)
    assert not stats()["drag_active"]
    no_drop("unexpected drop while draining cancelled drag")
    begin_drag();button(False)
    expect(target[1],"DROP",1);expect(source[1],"RESULT",1)
    print("QT_NATIVE_DND_ESCAPE_CANCEL_AND_RELEASE_PASS",flush=True)
    begin_drag();drawer();button(False)
    expect(source[1],"RESULT",0)
    assert not stats()["drag_active"]
    no_drop("unexpected drop behind modal")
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
