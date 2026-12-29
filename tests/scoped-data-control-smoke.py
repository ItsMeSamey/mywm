"""Production Wayland scoped data-control, actual MyTerm PTY and lease.
All selections are synthetic; no host display, clipboard, or package edits.
"""
import hashlib, json, os, pathlib, queue, re, shutil, socket, subprocess, sys, threading, time

binary, root = map(pathlib.Path, sys.argv[1:3])
term = pathlib.Path("/usr/bin/myterm")
assert os.getuid() == 0 and term.stat().st_uid == 0, "private uid/root-owned candidate mapping required"
assert hashlib.sha256(term.read_bytes()).hexdigest() == os.environ["MYWM_SCOPED_TERM_SHA"]
# Fail if the sandbox cannot supply an actual controlling PTY.
master, slave = os.openpty()
os.close(master)
os.close(slave)
runtime, home = root/"runtime", root/"home"
for path in (runtime, home, root/"config", root/"data", root/"cache", root/"state"):
    path.mkdir(mode=0o700, exist_ok=True)
env = dict(os.environ, HOME=str(home), XDG_RUNTIME_DIR=str(runtime), XDG_CONFIG_HOME=str(root/"config"),
           XDG_DATA_HOME=str(root/"data"), XDG_CACHE_HOME=str(root/"cache"), XDG_STATE_HOME=str(root/"state"),
           DBUS_SESSION_BUS_ADDRESS=f"unix:path={runtime}/no-session-bus",
           DBUS_SYSTEM_BUS_ADDRESS=f"unix:path={runtime}/no-system-bus",
           LIBGL_ALWAYS_SOFTWARE="1", LP_NUM_THREADS="1",
           __EGL_VENDOR_LIBRARY_FILENAMES="/usr/share/glvnd/egl_vendor.d/50_mesa.json",
           XDG_CURRENT_DESKTOP="mywm", MYWM_SCOPED_TEST_ROOT=str(root))
for key in ("DISPLAY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET", "QT_QPA_PLATFORMTHEME", "MYWM_QT_THEME_DEFAULT"):
    env.pop(key, None)
procs = []
def launch(args, environ, **kw):
    p = subprocess.Popen(args, env=environ, **kw)
    procs.append(p)
    return p
def wait(predicate, timeout=10):
    deadline=time.monotonic()+timeout
    while time.monotonic()<deadline:
        v=predicate()
        if v:return v
        time.sleep(.05)
    raise AssertionError("private scoped fixture timeout")
def reply(path, command):
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as s:
        s.settimeout(3)
        s.connect(str(path))
        s.sendall(command.encode()+b"\n")
        return s.makefile().readline().strip()
def connected(path):
    return reply(path,"connect")=="GLOBALS 1 1 1 1"
def denied(path):
    assert reply(path,"connect")=="GLOBALS 0 0 1 1", "inactive pane received privileged manager"
def read(path, protocol, target, expected, saved=False, mode="raw"):
    actual=reply(path,f"read {protocol} {target} {'saved' if saved else 'current'} {mode}")
    assert actual==expected,(protocol,target,expected,actual)
def write(path, protocol, target, value, mode="raw"):
    assert reply(path,f"set {protocol} {target} {mode} {value}")=="SET"
configured_focus=os.getenv("MYWM_TEST_FOCUS_CONFIG")
assert configured_focus in (None,"0","1")
if configured_focus is not None:
    config=root/"config"/"mywm";config.mkdir(mode=0o700)
    (config/"focus.conf").write_text(f"retain_workspace_focus = {'true' if configured_focus=='1' else 'false'}\n")
try:
    we=dict(env)
    prefix=os.getenv("MYWM_TEST_WESTON_PREFIX")
    if prefix:
        base=pathlib.Path(prefix)
        backend=next((base/"lib").rglob("headless-backend.so"))
        modules=backend.parent
        weston=base/"bin/weston"
        we.update(LD_LIBRARY_PATH=f"{base}/lib:{base}/lib/weston",
                  WESTON_MODULE_MAP=f"headless-backend.so={backend};pixman-renderer.so={modules}/pixman-renderer.so;kiosk-shell.so={base}/lib/weston/kiosk-shell.so")
    else:
        weston=shutil.which("weston")
        assert weston
    launch([weston,"--backend=headless","--renderer=pixman","--shell=kiosk","--socket=scoped-parent",
            "--width=1280","--height=720","--no-config","--idle-time=0",f"--log={root}/weston.log"],
           we,stdout=open(root/"weston-start.log","w"),stderr=subprocess.STDOUT)
    wait(lambda:(runtime/"scoped-parent").is_socket())
    # No --test-data-control: production scoped policy only.
    launch([binary,*(["--test-isolated-domains"] if configured_focus is None and os.getenv("MYWM_TEST_ISOLATED_DOMAINS")=="1" else [])],dict(env,WAYLAND_DISPLAY="scoped-parent"),stdout=open(root/"wm.log","w"),stderr=subprocess.STDOUT)
    def ready():
        m=re.search(r"mywm nested socket: ([^\s]+)",(root/"wm.log").read_text(errors="replace"))
        return m.group(1) if m and (runtime/f"mywm-{m.group(1)}.ctl").is_socket() else None
    display=wait(ready,12)
    clientenv=dict(env,WAYLAND_DISPLAY=display,QT_QPA_PLATFORM="wayland")
    ctl=runtime/f"mywm-{display}.ctl"
    def ipc(action,**args):
        with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as s:
            s.settimeout(3);s.connect(str(ctl));s.sendall(json.dumps(dict(action=action,**args)).encode()+b"\n")
            result=json.loads(s.makefile().readline())
        assert result["ok"],result
        return result["result"]
    def windows():return {w["id"]:w for w in ipc("windows")}
    def focus(id):
        ipc("focus",id=id)
        wait(lambda:windows().get(id,{}).get("focused"))
    def combo(mods,key):
        for code in mods:ipc("key",code=code,pressed=True)
        ipc("key",code=key,pressed=True);ipc("key",code=key,pressed=False)
        for code in reversed(mods):ipc("key",code=code,pressed=False)
    old=set(windows())
    launch([term,"--shell",root/"client","--focused","--cwd",root],clientenv,
           stdout=open(root/"term.log","w"),stderr=subprocess.STDOUT)
    tid=wait(lambda:next(iter(set(windows())-old),None))
    first=wait(lambda:next(iter(root.glob("pane-*.sock")),None))
    focus(tid);wait(lambda:connected(first))
    # Unrelated same-UID headless client is not a child of the focused pane.
    outside=subprocess.run([root/"client","--denied"],env=clientenv,capture_output=True,text=True,timeout=5)
    assert outside.returncode==0 and outside.stdout.strip()=="GLOBALS 0 0 1 1",outside
    # A real subprocess in the SAME controlling tty is still denied while
    # background. Moving its pgrp to the foreground admits both protocols
    # without a new terminal lease or an artificial focus/pane event.
    shell_pid=int(first.stem.removeprefix("pane-"))
    command=reply(first,"spawn-job").split()
    assert len(command)==2 and command[0]=="JOB",command
    job_pid=int(command[1]);job=root/f"job-{job_pid}.sock"
    wait(job.is_socket)
    def proc_group(pid):
        # Synthetic process only; kernel stat fields 4..8.
        return tuple(map(int,pathlib.Path(f"/proc/{pid}/stat").read_text().rsplit(")",1)[1].split()[1:6]))
    shell=proc_group(shell_pid);child=proc_group(job_pid)
    assert child[0]==shell_pid and shell[2]==child[2]==shell_pid and shell[3]!=0 and child[3]==shell[3],(shell,child)
    assert shell[1]==shell[4]==shell_pid and child[1]==job_pid and child[4]==shell_pid,(shell,child)
    denied(job)
    detached=reply(job,"spawn-detached").split()
    assert detached[0]=="DETACHED",detached
    detached_pid=int(detached[1]);dp=root/f"detached-{detached_pid}.sock";wait(dp.is_socket)
    stat=proc_group(detached_pid)
    assert stat[0]==job_pid and stat[1]==stat[2]==detached_pid and stat[3]==0 and stat[4]==-1,stat
    denied(dp)
    assert reply(first,"foreground-job")==f"GROUP {job_pid}"
    assert proc_group(job_pid)[4]==job_pid
    wait(lambda:connected(job))
    denied(first)
    wait(lambda:connected(dp))
    write(dp,"w","c","detached_clip")
    read(job,"e","c","VALUE detached_clip")
    write(dp,"e","p","detached_primary")
    read(job,"w","p","VALUE detached_primary")
    assert reply(dp,"save")=="SAVED"
    write(job,"w","c","foreground_child")
    read(job,"e","c","VALUE foreground_child")
    write(job,"e","p","foreground_child_primary")
    read(job,"w","p","VALUE foreground_child_primary")
    assert reply(job,"save")=="SAVED"
    # The detached peer owns both exact current sources at revocation.
    write(dp,"w","c","detached_committed_clip")
    write(dp,"e","p","detached_committed_primary")
    assert reply(dp,"save")=="SAVED"
    assert reply(first,"foreground-root")==f"GROUP {shell_pid}"
    assert proc_group(job_pid)[4]==shell_pid
    # Existing offers from the previously authorized foreground subprocess
    # must fail before reconnecting, even though its pane lease is unchanged.
    read(job,"w","c","EOF",saved=True);read(job,"e","p","EOF",saved=True)
    denied(job)
    read(dp,"w","c","EOF",saved=True);read(dp,"e","p","EOF",saved=True)
    wait(lambda:connected(first))
    read(first,"e","c","VALUE detached_committed_clip")
    read(first,"w","p","VALUE detached_committed_primary")
    write(dp,"e","c","forbidden_passive_set")
    assert reply(dp,"clear w p")=="SET"
    read(first,"e","c","VALUE detached_committed_clip")
    read(first,"w","p","VALUE detached_committed_primary")
    denied(dp)
    assert reply(first,"foreground-job")==f"GROUP {job_pid}"
    wait(lambda:connected(dp))
    write(dp,"e","c","detach_refocused")
    assert reply(dp,"save")=="SAVED"
    ipc("workspace",workspace=5)
    read(dp,"e","c","EOF",saved=True)
    denied(dp)
    ipc("workspace",workspace=0);focus(tid);wait(lambda:connected(dp))
    write(dp,"e","c","detach_after_blur")
    assert reply(dp,"save")=="SAVED"
    # The detached process remains alive after the real foreground parent
    # exits/reparents, but its old grant must not survive the parent pidfd.
    assert reply(job,"quit")=="BYE"
    wait(lambda:proc_group(detached_pid)[0]!=job_pid)
    read(dp,"e","c","EOF",saved=True)
    assert reply(first,"foreground-root")==f"GROUP {shell_pid}"
    wait(lambda:connected(first))
    read(first,"w","c","VALUE detach_after_blur")
    assert reply(dp,"clear e c")=="SET"
    write(dp,"w","c","forbidden_after_parent_exit")
    read(first,"w","c","VALUE detach_after_blur")
    # Exact current source is retired on client exit, no dangling data.
    assert reply(dp,"quit")=="BYE"
    wait(lambda:reply(first,"read w c current raw") in ("NONE","EOF"))
    print("DETACHED_FOREGROUND_DELEGATION_PASS actual session leader, background denied, foreground granted, passive owned source served with old read/set/clear denied, parent exit/reparent and source destruction handled",flush=True)
    def reaped():
        result=reply(first,"reap-job")
        assert result in ("RUNNING","REAPED"),result
        return result=="REAPED"
    wait(reaped)
    wait(lambda:connected(first))
    print("SAME_TTY_FOREGROUND_JOB PASS actual child, background pgrp denied, foreground pgrp admitted, old offer revoked",flush=True)
    if os.getenv("MYWM_TEST_CLIPBOARD_UTILITIES")=="1":
        assert shutil.which("wl-copy") and shutil.which("wl-paste") and shutil.which("nvim")
        (root/"utility-fixture.sh").write_text("""#!/bin/sh
set -eu
cd "$MYWM_SCOPED_TEST_ROOT"
exec > utility.log 2>&1
set -x
trap 'echo failure > utilities.done' EXIT
test "$(wl-paste --no-newline)" = "utility_seed"
printf %s actual_wl_copy | wl-copy --type text/plain
test "$(wl-paste --no-newline)" = "actual_wl_copy"
# The real Neovim clipboard provider launches wl-copy/wl-paste children.
nvim --clean -i NONE -n --headless \
  '+call assert_equal("actual_wl_copy", getreg("+"))' \
  '+call setreg("+", "actual_neovim_copy")' \
  '+call assert_equal("actual_neovim_copy", getreg("+"))' \
  '+call writefile([provider#clipboard#Executable()], "nvim-provider")' \
  '+sleep 1500m' '+if len(v:errors) | cquit | endif' '+qa!' &
nvim_pid=$!
for step in 1 2 3 4 5 6 7 8 9 10; do
    test ! -e nvim-provider || break
    sleep .05
done
cat nvim-provider
test "$(wl-paste --no-newline)" = "actual_neovim_copy"
wait "$nvim_pid"
test "$(wl-paste --no-newline)" = "actual_neovim_copy"
trap - EXIT
echo success > utilities.done
""")
        write(first,"e","c","utility_seed","text")
        assert reply(first,"run-utility").startswith("UTILITY ")
        wait(lambda:(root/"utilities.done").exists(),12)
        assert (root/"utilities.done").read_text().strip()=="success"
        read(first,"e","c","VALUE actual_neovim_copy",mode="text")
        print("ACTUAL_WL_COPY_NEOVIM_MYTERM_PTY_PASS",flush=True)
    # Both actual protocols and both selection targets.
    write(first,"w","c","WLR_clip")
    read(first,"e","c","VALUE WLR_clip")
    write(first,"e","p","EXT_primary")
    read(first,"w","p","VALUE EXT_primary")
    write(first,"e","c","text_fixture","text")
    # MyWM may asynchronously replace text source with its own exact
    # clipboard history blob; the value must remain identical.
    wait(lambda:reply(first,"read w c current text")=="VALUE text_fixture")
    write(first,"e","c","EXT_clip")
    read(first,"w","c","VALUE EXT_clip")
    write(first,"w","p","WLR_primary")
    read(first,"e","p","VALUE WLR_primary")
    assert reply(first,"save")=="SAVED"
    write(first,"w","c","replacement")
    read(first,"w","c","EOF",saved=True);read(first,"e","c","EOF",saved=True)
    write(first,"e","p","primary_replacement")
    read(first,"w","p","EOF",saved=True);read(first,"e","p","EOF",saved=True)
    assert reply(first,"save")=="SAVED"
    # Switch active pane through the real MyTerm shortcut. The former
    # foreground PTY remains foreground in its own kernel tty; only lease
    # revocation distinguishes it from the newly active pane.
    combo([29,42],20) # Ctrl+Shift+T
    second=wait(lambda:next((p for p in root.glob("pane-*.sock") if p!=first),None))
    wait(lambda:connected(second))
    read(first,"w","c","EOF",saved=True);read(first,"e","p","EOF",saved=True)
    write(first,"w","c","denied_old_pane")
    read(second,"e","c","VALUE replacement")
    denied(first)
    write(second,"e","c","active_second")
    write(second,"w","p","active_second_primary")
    read(second,"w","c","VALUE active_second")
    read(second,"e","p","VALUE active_second_primary")
    assert reply(second,"save")=="SAVED"
    # Standard core and primary selections still work with a normal focused
    # Wayland surface, and the background terminal cannot read them.
    old=set(windows())
    cp=launch([root/"core-client"],clientenv,stdin=subprocess.PIPE,stdout=subprocess.PIPE,
              stderr=open(root/"core.log","w"),text=True,bufsize=1)
    messages=queue.Queue()
    def core_reader():
        for line in cp.stdout:messages.put(line.strip())
        messages.put(None)
    threading.Thread(target=core_reader,daemon=True).start()
    def core_cmd(text):
        cp.stdin.write(text+"\n");cp.stdin.flush()
        prefix="DONE "+text.split()[0]
        end=time.monotonic()+5
        while time.monotonic()<end:
            result=messages.get(timeout=max(.01,end-time.monotonic()))
            if result is None:
                raise AssertionError(f"core client exited while waiting for {prefix}: {cp.poll()}")
            if result.startswith(prefix):return result
        raise AssertionError("core reply timeout")
    assert messages.get(timeout=5)=="READY"
    core_cmd("make")
    cid=wait(lambda:next(iter(set(windows())-old),None))
    focus(cid)
    wait(lambda:core_cmd("status").split()[2]=="1")
    core_cmd("setc-raw core_clip")
    assert core_cmd("readc-raw")=="DONE readc-raw core_clip"
    core_cmd("bindp")
    core_cmd("setp core_primary")
    assert core_cmd("readp")=="DONE readp core_primary"
    read(second,"w","c","EOF",saved=True);read(second,"e","p","EOF",saved=True)
    denied(second)
    focus(tid);wait(lambda:connected(second))
    read(second,"e","c","VALUE core_clip")
    write(second,"w","c","new_bank_value")
    write(second,"e","p","new_bank_primary")
    assert reply(second,"save")=="SAVED"
    # Stable absolute IDs: Special1 is still 5. Both protocols must revoke.
    ipc("workspace",workspace=5)
    read(second,"w","c","EOF",saved=True);read(second,"e","p","EOF",saved=True)
    denied(second)
    ipc("workspace",workspace=0);focus(tid);wait(lambda:connected(second))
    write(second,"w","c","locked_value")
    write(second,"e","p","locked_primary")
    assert reply(second,"save")=="SAVED"
    ipc("lock")
    assert ipc("status")["locked"],"private lock was not active"
    read(second,"w","c","EOF",saved=True);read(second,"e","p","EOF",saved=True)
    denied(second)
    print("SCOPED_DATA_CONTROL PASS actual MyTerm lease, WLR/ext clipboard+primary, replacement/EOF, inactive/same UID/focus/bank/lock denied, core selection intact",flush=True)
finally:
    for p in reversed(procs):
        if p.poll() is None:p.terminate()
    for p in reversed(procs):
        try:p.wait(timeout=2)
        except subprocess.TimeoutExpired:p.kill();p.wait()
