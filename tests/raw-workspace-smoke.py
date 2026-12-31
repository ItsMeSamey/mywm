"""Actual private wl_data_device cross-bank URI transfers and frame callbacks.

This is compositor protocol qualification only: no Qt, FUSE, live device,
production compositor or real file access. Only a parent-guarded runner may invoke it.
"""
from pathlib import Path
import json
import mmap
import os
import re
import signal
import stat
import subprocess
import sys
import time
from private_headless import PrivateHeadlessSession, result_receipt, wait_for

FIELDS = ("activated suspended configs attaches frames pending under started serial sent finished cancelled "
          "source_action enters leaves drops received last_enter last_leave last_drop last_finish "
          "live_generation live_action icon_frames").split()
KEY_SUPER, KEY_S, KEY_2, KEY_ESC, BTN_LEFT = 125, 31, 3, 1, 272


def require(condition, detail):
    if not condition:
        raise AssertionError(detail)


class Client:
    def __init__(self, session, exe, tag, source, path, destination, evidence):
        self.tag, self.session = tag, session
        self.log = session.root / (tag + ".log")
        self.p = session.launch_client([exe, "source" if source else "target", path, destination], tag,
                                       dict({"WAYLAND_DEBUG": "client"}, **({"MYWM_PRIVATE_DRAG_FRAME":"1"} if getattr(session,"drag_frame_fd",None) is not None else {})), command_pipe=True)
        evidence.append(self.log)
        self.fd = os.open(self.log, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        require(stat.S_ISREG(os.fstat(self.fd).st_mode), "client log not regular")
        self.pending, self.total = bytearray(), 0
        self.line("READY")
        before = set(windows(session))
        report = self.command("make")
        require(report["attaches"] == 1 and report["configs"] > 0, report)
        def mapped():
            fresh = set(windows(session)) - before
            require(len(fresh) <= 1, fresh)
            if fresh:
                ident = next(iter(fresh))
                if windows(session)[ident]["rect"]:
                    return ident
        self.id = wait_for(mapped, tag + " mapped")
        wait_for(lambda: self.command("status")["frames"] > 0, tag + " initial frame")

    def line(self, prefix):
        end = time.monotonic() + 4
        while time.monotonic() < end:
            if (newline := self.pending.find(b"\n")) >= 0:
                line = bytes(self.pending[:newline]).decode("utf-8", errors="replace")
                del self.pending[:newline+1]
                if line == prefix or line.startswith(prefix + " "):
                    return line
                continue  # preserve independent wire debug in the owned file
            data = os.read(self.fd, min(4096, (512 << 10) + 1 - self.total))
            if data:
                self.total += len(data)
                require(self.total <= 512 << 10, self.tag + " log exceeded bound")
                self.pending.extend(data)
                continue
            require(self.p.poll() is None, self.tag + " exited before reply")
            time.sleep(.02)
        raise TimeoutError(self.tag + " " + prefix)

    def command(self, cmd):
        require(cmd in ("make", "frame", "arm", "status", "offset"), cmd)
        fd = self.p.stdin.fileno()
        os.set_blocking(fd, False)
        data = (cmd + "\n").encode("ascii")
        require(os.write(fd, data) == len(data), "short command")
        row = self.line("DONE " + cmd).split()[2:]
        require(len(row) == len(FIELDS), row)
        values = dict(zip(FIELDS, map(int, row)))
        require(all(x >= 0 for x in values.values()), values)
        return values

    def stop(self, abrupt=False):
        if self.p.poll() is None:
            if abrupt:
                self.p.kill()
                self.p.wait(timeout=4)
                require(self.p.returncode == -signal.SIGKILL, self.tag + " not killed")
            else:
                require(os.write(self.p.stdin.fileno(), b"quit\n") == 5, "short quit")
                self.p.wait(timeout=4)
                require(self.p.returncode == 0, (self.tag, self.p.returncode))
        if self.fd is not None:
            os.close(self.fd)
            self.fd = None
        if self.p.stdin is not None and not self.p.stdin.closed:
            self.p.stdin.close()
        wait_for(lambda: self.id not in windows(self.session), self.tag + " retired")

    def raw(self):
        with self.log.open("rb") as stream:
            data = stream.read((512 << 10) + 1)
        require(len(data) <= 512 << 10, "wire evidence exceeded bound")
        return data.decode(errors="replace")


def windows(s):
    return {w["id"]: w for w in s.ipc("windows")}


def active(s, bank, slot):
    v = s.ipc("status")
    return v["bank"] == bank and v["slot"] == slot and not v["locked"]


def setup(s, bank, slot):
    s.ipc("workspace", bank=bank, slot=slot)
    wait_for(lambda: active(s, bank, slot), "setup workspace")


def shortcut(s, code, held=False):
    if not held:
        s.key(KEY_SUPER, True)
    try:
        s.key(code, True)
        s.key(code, False)
    finally:
        if not held:
            s.key(KEY_SUPER, False)


def members(s, specs):
    all_windows = windows(s)
    for ident, bank, slot, visible in specs:
        row = all_windows.get(ident)
        if row is None or (row["bank"], row["slot"], bool(row["rect"])) != (bank, slot, visible):
            return None
    return all_windows


def place(s, client, x, y):
    s.ipc("geometry", id=client.id, x=x, y=y, width=320, height=220)
    wanted = [x, y, 320, 220]
    wait_for(lambda: (v := windows(s).get(client.id)) and v["rect"] == wanted and v["floating"], "floating geometry")


def center(s, client):
    rows = s.windows()
    x, y, w, h = rows[client.id]["rect"]
    require((w, h) == (320, 220), rows[client.id])
    point = (x+w//2, y+h//2)
    s.assert_hit({i:tuple(v["rect"]) for i,v in rows.items()}, client.id, point)
    return point


def create_payload(root, tag, evidence):
    path = root / (tag + ".txt")
    content = ("private raw Wayland URI: " + tag + "\n").encode()
    with path.open("xb") as stream:
        stream.write(content)
    evidence.append(path)
    return path, content


def paused_parent_case(s, exe, evidence):
    # This unmapped client performs two real wl_display round trips per
    # status. Only the private Weston child stops, never the compositor.
    log = s.root / "sync.log"
    evidence.append(log)
    proc = s.launch_client([exe, "source", s.root/"sync-src", s.root/"sync-dst"],
                           "sync", command_pipe=True)
    wait_for(lambda: b"READY" in log.read_bytes(), "sync client registration")
    require(s.outer.poll() is None, "private parent exited")
    try:
        s.outer.send_signal(signal.SIGSTOP)
        # Allow any frame already in flight to finish.
        time.sleep(.5)
        s.ipc("status")
        for n in range(1, 5):
            proc.stdin.write(b"status\n")
            proc.stdin.flush()
            wait_for(lambda: log.read_bytes().count(b"DONE status") == n,
                     "display sync without parent redraw", 3)
    finally:
        s.outer.send_signal(signal.SIGCONT)
        proc.stdin.close()
    require(proc.wait(timeout=4) == 0, "sync client exit")
    print("RAW_PAUSED_PARENT_SYNC_PASS", flush=True)


def frame_case(s, exe, evidence):
    setup(s, "normal", 2)
    path, _ = create_payload(s.root, "frame-payload", evidence)
    a = Client(s, exe, "frame-a", False, path, s.root/"frame-a-unexpected", evidence)
    b = Client(s, exe, "frame-b", False, path, s.root/"frame-b-unexpected", evidence)
    try:
        place(s,a,90,100);place(s,b,500,100)
        s.ipc("focus", id=b.id)
        stable = wait_for(lambda: v if not (v := a.command("status"))["activated"] and not v["suspended"] and not v["pending"] else None, "unfocused visible A")
        require(b.command("status")["activated"], "B must own real activation")
        a.command("frame")
        got = wait_for(lambda: v if (v := a.command("status"))["frames"] > stable["frames"] else None, "visible callback only")
        require(got["frames"] == stable["frames"]+1 and got["attaches"] == stable["attaches"], (stable,got))
        setup(s,"special",1);setup(s,"normal",2)  # remember exact destination
        s.ipc("move_workspace",id=a.id,bank="special",slot=1)
        hidden = wait_for(lambda: v if (v := a.command("status"))["suspended"] else None, "A real hidden state")
        require(members(s,((a.id,"special",1,False),(b.id,"normal",2,True))), "wrong hidden owner")
        requested=a.command("frame");require(requested["pending"] and requested["frames"]==hidden["frames"],requested)
        time.sleep(.4)
        still=a.command("status")
        require(still["pending"] and still["frames"]==hidden["frames"] and still["attaches"]==hidden["attaches"],still)
        shortcut(s,KEY_S)
        wait_for(lambda: active(s,"special",1), "shortcut reveal")
        restored=wait_for(lambda: v if not (v := a.command("status"))["suspended"] and not v["pending"] and v["frames"]>still["frames"] else None,"reveal exact pending callback")
        require(restored["frames"]==still["frames"]+1 and restored["attaches"]==still["attaches"],restored)
        require(members(s,((a.id,"special",1,True),(b.id,"normal",2,False))),"wrong revealed owner")
        print("RAW_VISIBLE_UNFOCUSED_FRAME_PASS",stable,got,flush=True)
        print("RAW_HIDDEN_NO_FRAME_REVEAL_PENDING_PASS",hidden,still,restored,flush=True)
    finally:
        a.stop();b.stop()


def wire_start(c, serial):
    raw = c.raw()
    starts = list(re.finditer(r'wl_data_device[#@]\d+\.start_drag\(wl_data_source([#@]\d+),[^\n]*?,\s*(\d+)\)', raw))
    require(len(starts)==1 and int(starts[0].group(2))==serial, ("single real source/serial",serial))
    source=re.escape("wl_data_source"+starts[0].group(1))
    require(re.search(r'wl_pointer[#@]\d+\.button\('+str(serial)+r',\s*\d+,\s*272,\s*1\)',raw[:starts[0].start()]),"missing real input serial")
    require(re.search(source+r'\.offer\("text/uri-list"\)',raw[:starts[0].start()]),"missing source MIME")
    require(re.search(source+r'\.set_actions\(1\)',raw[:starts[0].start()]),"missing COPY source actions")
    return source,starts[0].start()


def wire_target(c):
    raw=c.raw();events=list(re.finditer(r'wl_data_device[#@]\d+\.(?:enter\((\d+),[^\n]*?wl_data_offer([#@]\d+)\)|leave\(\))',raw))
    require(events and events[-1].group(1),c.tag+" no live wire offer")
    event=events[-1]; offer=re.escape("wl_data_offer"+event.group(2));tail=raw[event.end():]
    require(re.search(offer+r'\.accept\('+event.group(1)+r',\s*"text/uri-list"\)',tail),"missing exact offer accept")
    require(re.search(offer+r'\.set_actions\(1,\s*1\)',tail) and re.search(offer+r'\.action\(1\)',tail),"missing negotiated COPY")
    return offer,event.end()


def wire_drop(c, receipt):
    offer,at=receipt;tail=c.raw()[at:]
    drops=list(re.finditer(r'wl_data_device[#@]\d+\.drop\(\)',tail)); receives=list(re.finditer(offer+r'\.receive\("text/uri-list",',tail));finishes=list(re.finditer(offer+r'\.finish\(\)',tail))
    require(len(drops)==len(receives)==len(finishes)==1 and drops[0].start()<receives[0].start()<finishes[0].start(),"exact drop→receive→finish wire ordering")
    require(not re.search(r'wl_data_device[#@]\d+\.(?:enter|leave)\(',tail[:drops[0].start()]),"old/replaced offer received drop")
    require(not re.search(offer+r'\.destroy\(',tail[:finishes[0].start()]),"premature offer destruction")


def no_output(path):
    return not path.exists() and not path.is_symlink()


def drag_case(s, exe, label, sbank, sslot, dbank, dslot, terminal, evidence, *, instrumented=True, direct=False):
    path, content=create_payload(s.root,label,evidence)
    old_out=s.root/(label+"-old");new_out=s.root/(label+"-new")
    setup(s,sbank,sslot)
    source=Client(s,exe,label+"-source",True,path,s.root/(label+"-source-unexpected"),evidence)
    old=Client(s,exe,label+"-old-target",False,path,old_out,evidence)
    place(s,source,90,100);place(s,old,500,100)
    setup(s,dbank,dslot)
    target=Client(s,exe,label+"-target",False,path,new_out,evidence)
    place(s,target,500,100)
    setup(s,sbank,sslot)
    specs=((source.id,sbank,sslot,True),(old.id,sbank,sslot,True),(target.id,dbank,dslot,False))
    require(members(s,specs),"seeded wrong membership")
    before=s.stats() if instrumented else None;held=False
    try:
        s.move(*center(s,source));wait_for(lambda:source.command("status")["under"],"source real pointer enter")
        source.command("arm");s.button(BTN_LEFT,True);held=True
        start=wait_for(lambda:v if (v:=source.command("status"))["started"]==1 else None,"native source start")
        if instrumented:
            wait_for(lambda:s.stats()["drag_active"] and s.stats()["drags"]==before["drags"]+1,"one compositor drag")
        source_receipt=wire_start(source,start["serial"])
        # Actual icon callback and compositor real icon element admission;
        # this is not a screenshot or proof of visual aesthetics.
        wait_for(lambda:source.command("status")["icon_frames"]>0,"actual drag icon callback")
        if instrumented:
            wait_for(lambda:s.stats()["drag_icon_frames"]>before["drag_icon_frames"],"compositor render element")
        s.move(*center(s,old))
        old_live=wait_for(lambda:v if (v:=old.command("status"))["live_generation"] and v["live_action"]==1 else None,"old target accepted")
        old_wire=wire_target(old)
        require(no_output(old_out) and no_output(new_out),"premature file output")
        if direct:
            s.ipc("workspace",bank=dbank,slot=dslot)
        elif sbank==dbank:
            require(dslot==2,"expected Super+2 destination")
            shortcut(s,KEY_2)
        else:
            shortcut(s,KEY_S)
        wait_for(lambda:active(s,dbank,dslot),"workspace change during drag")
        require(source.command("status")["cancelled"]==0,"workspace switch cancelled original drag")
        wait_for(lambda:members(s,((source.id,sbank,sslot,False),(old.id,sbank,sslot,False),(target.id,dbank,dslot,True))),"cross-bank membership")
        old_left=wait_for(lambda:v if (v:=old.command("status"))["last_leave"]==old_live["live_generation"] and not v["live_generation"] else None,"old exact offer leave")
        require(old_left["drops"]==0 and no_output(old_out) and source.p.poll() is None,"wrong old-target or drag ownership")
        if instrumented:
            require(s.stats()["drag_active"],"lost internal drag owner")
        require(re.search(r'wl_data_device[#@]\d+\.leave\(\)',old.raw()[old_wire[1]:]),"old wire offer lacks leave")
        s.move(*center(s,target))
        live=wait_for(lambda:v if (v:=target.command("status"))["live_generation"] and v["live_action"]==1 else None,"destination exact accepted offer")
        receipt=wire_target(target)
        require(wire_start(source,start["serial"])==source_receipt and no_output(new_out),"source changed or early output")
        if instrumented:
            require(s.stats()["drags"]==before["drags"]+1,"duplicate internal drag")
        if terminal=="drop":
            s.button(BTN_LEFT,False);held=False
            delivered=wait_for(lambda:v if (v:=target.command("status"))["received"]==1 else None,"actual destination URI transfer")
            done=wait_for(lambda:v if (v:=source.command("status"))["finished"]==1 else None,"source finished")
            require(delivered["drops"]==1 and delivered["last_drop"]==delivered["last_finish"]==live["live_generation"],delivered)
            require(done["started"]==1 and done["sent"]==1 and done["cancelled"]==0,done)
            require(new_out.read_bytes()==content,"destination byte mismatch");evidence.append(new_out)
            wire_drop(target,receipt)
            require(len(re.findall(source_receipt[0]+r'\.dnd_finished\(\)',source.raw()[source_receipt[1]:]))==1,"missing exact source wire finish")
        elif terminal=="cancel":
            s.key(KEY_ESC,True);s.key(KEY_ESC,False);s.button(BTN_LEFT,False);held=False
            done=wait_for(lambda:v if (v:=source.command("status"))["cancelled"]==1 else None,"source cancel")
            require(done["finished"]==0 and done["sent"]==0,done)
        else:
            require(terminal=="disconnect",terminal);source.stop(abrupt=True)
            if instrumented:
                wait_for(lambda:not s.stats()["drag_active"],"dead source grab retirement")
            else:
                # Release qualification observes the actual target offer and
                # protocol retirement instead of an instrumentation counter.
                wait_for(lambda:not target.command("status")["live_generation"],"dead source offer retirement")
            s.button(BTN_LEFT,False);held=False
        if instrumented:
            wait_for(lambda:not s.stats()["drag_active"],"drag retirement")
            require(s.stats()["drags"]==before["drags"]+1,"duplicate internal drag")
        require(no_output(old_out) and path.read_bytes()==content,"old output or changed source")
        require(not re.search(r'wl_data_device[#@]\d+\.drop\(\)',old.raw()),"old target got drop")
        if terminal!="drop":
            time.sleep(.2);require(no_output(new_out) and target.command("status")["drops"]==0,"cancelled operation dropped")
            require(not re.search(r'wl_data_device[#@]\d+\.drop\(\)',target.raw()),"cancelled wire drop")
        print("RAW_WORKSPACE_DND_"+terminal.upper()+"_PASS",label,sbank,sslot,dbank,dslot,flush=True)
    finally:
        if held:
            s.key(KEY_ESC,True);s.key(KEY_ESC,False);s.button(BTN_LEFT,False)
        for c in (source,old,target):
            c.stop()


def window_case(s,exe,evidence,*,instrumented=True):
    path,_=create_payload(s.root,"window-payload",evidence)
    def make(tag):return Client(s,exe,tag,False,path,s.root/(tag+"-unexpected"),evidence)
    setup(s,"normal",2);m=make("window-mover");u=make("window-unrelated");place(s,m,90,100);place(s,u,500,100)
    setup(s,"special",2);b=make("window-special2");place(s,b,500,100)
    setup(s,"special",1);a=make("window-special1");place(s,a,500,100)
    setup(s,"normal",2);s.ipc("focus",id=m.id);start=windows(s)[m.id]["rect"]
    srcx,srcy=center(s,m);dx,dy=36,22;before=s.stats()["drags"] if instrumented else None;held=super_held=False
    def expected():return [start[0]+dx,start[1]+dy,*start[2:]]
    try:
        s.move(srcx,srcy);s.key(KEY_SUPER,True);super_held=True;s.button(BTN_LEFT,True);held=True
        s.move(srcx+dx,srcy+dy);wait_for(lambda:windows(s)[m.id]["rect"]==expected(),"first real window move")
        for bank,slot,code in (("special",1,KEY_S),("special",2,KEY_2),("normal",2,KEY_S)):
            shortcut(s,code,held=True);wait_for(lambda:active(s,bank,slot),"window drag workspace")
            rows=wait_for(lambda:members(s,((m.id,bank,slot,True),(u.id,"normal",2,bank=="normal"),(a.id,"special",1,bank=="special" and slot==1),(b.id,"special",2,bank=="special" and slot==2))),"window drag exact membership")
            require(rows[m.id]["rect"]==expected() and rows[m.id]["floating"],rows[m.id])
            if instrumented:
                require(not s.stats()["drag_active"] and s.stats()["drags"]==before,"unexpected data-device drag")
            dx+=12;dy+=8;s.move(srcx+dx,srcy+dy);wait_for(lambda:windows(s)[m.id]["rect"]==expected(),"continued same window move")
        s.button(BTN_LEFT,False);held=False;s.key(KEY_SUPER,False);super_held=False
        s.move(srcx+dx+12,srcy+dy+8);time.sleep(.2)
        require(windows(s)[m.id]["rect"]==expected() and active(s,"normal",2),"window release not retired")
        if instrumented:
            require(s.stats()["drags"]==before,"unexpected internal drag")
        for c in (m,u,a,b):
            require(not re.search(r"wl_data_device[#@]\d+\.(?:start_drag|enter|drop)\(",c.raw()),"unexpected native data-device drag")
        print("RAW_WORKSPACE_WINDOW_MULTIHOP_PASS",flush=True)
    finally:
        if held:s.button(BTN_LEFT,False)
        if super_held:s.key(KEY_SUPER,False)
        for c in (m,u,a,b):c.stop()


def instrumentation_case(s, wm, instrumented):
    """Determine the *actual executable* profile and reject fixture leakage."""
    markers = (b"MYWM_LOG_STATS", b"gpu_resource_accounting", b"gl_storage_requests",
               b"peak_known_bytes", b"--diagnostics", b"private keyboard fixture required",
               b"--test-data-control", b"--test-ime-private", b"--test-isolated-domains", b"--test-render-node", b"--status-notifier-test-host",
               b"--test-drag-frame", b"MYWM_TEST_DRAG_FRAME_FD", b"fixture-keyboard-remove",
               b"MYWM_PRIVATE_IME_SERVER_FD", b"MYWM_PRIVATE_IME_FIXTURE")
    with wm.open("rb") as stream, mmap.mmap(stream.fileno(), 0, access=mmap.ACCESS_READ) as elf:
        for marker in markers:
            require((elf.find(marker) >= 0) == instrumented, ("incorrect profile marker", marker))
    help_result = subprocess.run([wm,"--help"],env=s.client_env(),capture_output=True,timeout=5)
    require(help_result.returncode==0 and (b"--diagnostics" in help_result.stdout)==instrumented,help_result.stdout)
    require(s.stat_socket.exists()==instrumented,"unexpected diagnostics socket profile")
    # Actual public control socket is serviced in both profiles.
    require(not s.ipc("status")["locked"],"unexpected locked nested session")
    if instrumented:
        snap = s.stats()
        require("gpu_resource_accounting" in snap and "allocations" in snap["gpu_resource_accounting"]["classes"]["gl_shm_upload"],"missing debug accounting")
        require("gpu_resource_accounting" in s.ipc("resources"),"missing debug resources endpoint")
    else:
        sections = subprocess.check_output(["/usr/bin/readelf","-SW",wm],text=True,timeout=5)
        require(not re.search(r"\s\.(?:symtab|strtab|debug_\S*)\s",sections),"release contains non-runtime symbols/debug sections")
        require(".dynsym" in sections and ".eh_frame" in sections and ".note.gnu.build-id" in sections,"missing runtime symbols/unwind/build ID")
        # Rejected before starting a second compositor/socket, even with a
        # valid private nested display and claimed fixture environment.
        original=set(s.runtime.iterdir())
        env=dict(s.client_env(),MYWM_PRIVATE_IME_FIXTURE="1",MYWM_PRIVATE_IME_SERVER_FD="99")
        for arg in ("--diagnostics","--test-data-control","--test-ime-private","--test-cursor",
                    "--test-drag-frame","--preview-panel","--preview-settings","--preview-capture",
                    "--test-capture","--test-isolated-domains","--test-render-node","--preview-ui","--preview-lock","--status-notifier-test-host"):
            result=subprocess.run([wm,arg],env=env,capture_output=True,timeout=5)
            require(result.returncode!=0 and b"unsupported startup option" in result.stderr and arg.encode() in result.stderr,(arg,result.returncode,result.stderr))
        require(set(s.runtime.iterdir())==original,"disabled flags started another socket")
        for action,fields in (("resources",{}),("fixture-key",{"device":1,"code":30,"pressed":True}),
                              ("fixture-button",{"device":1,"code":272,"pressed":True}),
                              ("fixture-keyboard-remove",{"device":1}),
                              ("fixture-pointer-remove",{"device":1}),("fixture-keyboard-pause",{})):
            try:
                s.ipc(action,**fields)
            except RuntimeError as exc:
                require("unknown action" in str(exc),(action,exc))
            else:
                raise AssertionError("debug IPC action admitted by release: "+action)
        require(not s.stat_socket.exists(),"release created stats listener")
        require(not s.ipc("status")["locked"],"rejected debug requests altered normal IPC")
    print("MYWM_INSTRUMENTATION_PROFILE_PASS", "debug" if instrumented else "release",flush=True)


def main():
    root,weston,wm,exe,pins=map(Path,sys.argv[1:6]);artifacts=json.loads(pins.read_text())
    profile=sys.argv[6] if len(sys.argv)==7 else "debug"
    require(len(sys.argv) in (6,7) and profile in ("debug","release"),"invalid profile")
    instrumented=profile=="debug"
    fixture=os.environ.get("MYWM_TEST_ISOLATED_DOMAINS")=="1"
    configured=os.environ.get("MYWM_TEST_FOCUS_CONFIG")
    require(configured in (None,"0","1"),"invalid ordinary focus test config")
    require(not fixture or instrumented,"private debug flag cannot be used in release")
    require(not fixture or configured is None,"choose ordinary config or debug fixture")
    system_default=os.environ.get("MYWM_TEST_FOCUS_SYSTEM_DEFAULT","0")
    require(system_default in ("0","1"),"invalid packaged-default expectation")
    isolated=fixture or (configured=="1" if configured is not None else system_default=="1")
    checks={"instrumentation-profile":False,"visible-callback":False,"normal-to-special":False,"special-to-normal":False,"cancel":False,"disconnect":False,"window-multihop":False}
    evidence=[]
    with PrivateHeadlessSession(root,weston,wm,parent_mnt=os.environ["MYWM_TEST_PARENT_MNT_NS"],parent_pid=os.environ["MYWM_TEST_PARENT_PID_NS"],executables=[exe],size=(1280,720),isolated_domains=fixture,focus_config=None if configured is None else configured=="1") as s:
        instrumentation_case(s,wm,instrumented);checks["instrumentation-profile"]=True
        require(s.ipc("status")["retain_workspace_focus"]==isolated,"ordinary startup focus selection was not loaded")
        paused_parent_case(s,exe,evidence)
        for label,bank,slot,direct in (("ipc-slot","normal",2,True),
                                       ("key-slot","normal",2,False),
                                       ("ipc-bank","special",1,True)):
            drag_case(s,exe,label,"normal",1,bank,slot,"drop",evidence,
                      instrumented=instrumented,direct=direct)
            checks[label]=True
        frame_case(s,exe,evidence);checks["visible-callback"]=True
        for label,sbank,sslot,dbank,dslot,terminal in (("normal-to-special","normal",2,"special",1,"drop"),("special-to-normal","special",1,"normal",2,"drop"),("cancel","normal",2,"special",1,"cancel"),("disconnect","special",1,"normal",2,"disconnect")):
            drag_case(s,exe,label,sbank,sslot,dbank,dslot,terminal,evidence,instrumented=instrumented);checks[label]=True
        window_case(s,exe,evidence,instrumented=instrumented);checks["window-multihop"]=True
        require(not windows(s),"retained roots")
        if instrumented:
            require(not s.stats()["drag_active"],"retained internal drag")
        else:
            require(not s.stat_socket.exists(),"release created stats listener during actual rendering")
    evidence.extend(root/x for x in ("wm.log","weston.log","weston-render.log"))
    result_receipt(root,"raw-workspace-isolated-domains" if isolated else "raw-workspace" if instrumented else "raw-workspace-release",checks,artifacts,evidence)
    print("RAW_WORKSPACE_COMPOSITOR_QUALIFICATION_PASS",profile,flush=True)

if __name__=="__main__":main()
