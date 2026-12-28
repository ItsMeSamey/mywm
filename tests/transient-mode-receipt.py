"""Focused exact XDG mode response protocol fixture, isolated software-only.

Parent runner must provide independently pinned old/fixed normal MyWM products,
the same compiled raw client, and signed Weston runtime; private_headless
enforces namespace, socket ownership, no real devices/home/network.
"""
import hashlib
import json
import os
from pathlib import Path
import stat
import sys
import time
from private_headless import PrivateHeadlessSession, result_receipt, wait_for

MODES=("maximize","maximize-repeat","unmaximize","unmaximize-repeat",
       "fullscreen","fullscreen-repeat","unfullscreen","unfullscreen-repeat")
root, weston, binary, client, pinfile = map(Path, sys.argv[1:6])
variant = sys.argv[6]
assert variant in ("before","after")
pins=json.loads(pinfile.read_text())
for name,path in (("mywm",binary),("client",client)):
    assert hashlib.sha256(path.read_bytes()).hexdigest()==pins[name]
checks={}
log=root/"client.log"
def read_log():
    fd=os.open(log,os.O_RDONLY|os.O_NOFOLLOW|os.O_NONBLOCK|os.O_CLOEXEC)
    try:
        st=os.fstat(fd)
        assert stat.S_ISREG(st.st_mode) and st.st_uid==os.getuid() and st.st_size<=512*1024
        with os.fdopen(fd,"rb",closefd=False) as stream:
            b=stream.read(512*1024+1)
        assert len(b)<=512*1024
        return b.decode(errors="replace").splitlines()
    finally: os.close(fd)

with PrivateHeadlessSession(root,weston,binary,
        parent_mnt=os.environ["MYWM_TEST_PARENT_MNT_NS"],
        parent_pid=os.environ["MYWM_TEST_PARENT_PID_NS"],
        executables=[client],size=(960,640),bus=False) as session:
    p=session.launch_client([client],"client",{"WAYLAND_DEBUG":"client"},command_pipe=True)
    def line(prefix):
        def received():
            for entry in read_log():
                if entry==prefix or entry.startswith(prefix+" "): return entry
            assert p.poll() is None,(prefix,p.returncode,read_log()[-20:])
        return wait_for(received,prefix,timeout=6)
    def send(command):
        fd=p.stdin.fileno();os.set_blocking(fd,False)
        data=(command+"\n").encode("ascii")
        assert os.write(fd,data)==len(data)
    def make(command):
        before=set(session.windows())
        send(command)
        values=line("DONE "+command).split()
        def mapped():
            rows=session.windows()
            fresh=set(rows)-before
            assert len(fresh)<=1
            if fresh:
                ident=next(iter(fresh))
                return ident,rows[ident]
        ident,row=wait_for(mapped,command+" mapped")
        return ident,row,values
    line("READY")
    parent,_,_=make("main")
    dialog,row,values=make("pre-early-modes")
    assert tuple(map(int,values[2:4]))==(0,0)
    assert int(values[6])==0 and tuple(map(int,values[8:10]))==(320,220)
    assert row["floating"] and row["group"] is None and row["parent"]==parent
    assert row["rect"][2:]==[320,220]
    checks["early_requests_no_premature_natural_initial_configure"]=True
    keys=("rect","floating","group","parent","focused")
    original={i:{k:session.windows()[i][k] for k in keys} for i in (parent,dialog)}
    send("denied-modes")
    if variant=="before":
        assert p.wait(timeout=6)==17
        lines=read_log()
        assert "missing mandatory transient configure: maximize" in lines
        checks["old_missing_mandatory_configure_reproduced"]=True
    else:
        line("DONE denied-modes")
        receipts=[x.split() for x in read_log() if x.startswith("MODE_RECEIPT ")]
        assert [x[1] for x in receipts]==list(MODES),receipts
        assert all(int(x[3])==int(x[2])+1 and list(map(int,x[4:]))==[0,0,320,220] for x in receipts)
        after={i:{k:session.windows()[i][k] for k in keys} for i in (parent,dialog)}
        assert after==original,(original,after)
        checks["all_eight_mandatory_configures_natural_unchanged"]=True
        checks["parent_dialog_geometry_group_focus_unchanged"]=True
        send("quit");assert p.wait(timeout=6)==0
    wait_for(lambda:not session.windows(),"raw client windows retired")
    checks["windows_retired"]=True
result_receipt(root,"transient-mode-"+variant,checks,pins,[log,root/"wm.log",root/"weston.log"])
print("TRANSIENT MODE RECEIPT",variant,"PASS",flush=True)
