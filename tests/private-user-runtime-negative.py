from pathlib import Path
import os,socket,stat,sys
from private_headless import require_isolation,synthetic_user_runtime
root=Path("/work/run")
parent_mnt=os.environ["MYWM_TEST_PARENT_MNT_NS"]
parent_pid=os.environ["MYWM_TEST_PARENT_PID_NS"]
parent_device=os.environ["MYWM_TEST_PARENT_RUN_DEVICE"]
run=Path("/run")
marker=b"owned-negative-fixture\n"
def attempt(expected,device=parent_device):
    try:
        with synthetic_user_runtime(root,parent_mnt=parent_mnt,parent_pid=parent_pid,
                parent_run_device=device,marker_name="owned-negative-marker",marker=marker):
            raise AssertionError("unexpected admission")
    except RuntimeError as exc:
        assert str(exc)==expected,(str(exc),expected)
    print("NEGATIVE_FACTORY_REJECTED",expected)
require_isolation(root,parent_mnt,parent_pid)
if sys.argv[1]=="subordinate":
    assert (run/"subordinate").is_dir()
    attempt("synthetic /run contains a subordinate mount")
    assert (run/"subordinate").is_dir() and not (run/"user").exists()
else:
    # Same device alias cannot be admitted, even inside the isolated namespace.
    st=run.lstat()
    attempt("synthetic /run aliases the host device",f"{os.major(st.st_dev)}:{os.minor(st.st_dev)}")
    assert not (run/"user").exists()
    os.chmod(run,0o755)
    try: attempt("expected an owner-only synthetic /run")
    finally: os.chmod(run,0o700)
    # A preexisting marker at the run root and a preexisting user/runtime
    # directory are both refused, without deleting either.
    existing=run/"existing-marker";existing.write_bytes(b"keep")
    attempt("synthetic /run was not empty")
    assert existing.read_bytes()==b"keep";existing.unlink()
    user=run/"user";user.mkdir(mode=0o700)
    foreign=user/"existing-marker";foreign.write_bytes(b"keep")
    attempt("fixture exposes forbidden host resource /run/user")
    assert foreign.read_bytes()==b"keep";foreign.unlink();user.rmdir()
    # Deliberately leave an owned test socket. The factory must fail exact
    # cleanup and leave it intact, not recursively delete unretired resources.
    try:
        with synthetic_user_runtime(root,parent_mnt=parent_mnt,parent_pid=parent_pid,
                parent_run_device=parent_device,marker_name="owned-negative-marker",marker=marker) as runtime:
            leftover=runtime/"leftover.sock"
            with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as sock:
                sock.bind(str(leftover))
    except RuntimeError as exc:
        assert str(exc)=="synthetic runtime changed or contains unretired fixture resources",str(exc)
        assert stat.S_ISSOCK(leftover.lstat().st_mode)
        assert (runtime/"owned-negative-marker").read_bytes()==marker
        print("NEGATIVE_FACTORY_REJECTED leftover socket retained exactly")
    else: raise AssertionError("cleanup accepted a leftover socket")
print("PRIVATE_SYNTHETIC_RUNTIME_NEGATIVES_PASS",sys.argv[1])
