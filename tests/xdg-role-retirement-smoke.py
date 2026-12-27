from pathlib import Path
import sys,os,json,subprocess
from private_headless import PrivateHeadlessSession
root=Path(sys.argv[1]);root.mkdir(mode=0o700)
wm,weston,client=map(Path,sys.argv[2:5])
checks={}
with PrivateHeadlessSession(root,weston,wm,
    parent_mnt=os.environ['PARENT_MNT_NS'],parent_pid=os.environ['PARENT_PID_NS'],
    executables=[client],size=(960,640),private_capture=False,bus=False) as session:
    for case in ('top','popup'):
        process=session.launch_client([str(client),case],case)
        try: outcome=process.wait(timeout=18)
        except subprocess.TimeoutExpired:
            process.terminate()
            try: process.wait(timeout=3)
            except subprocess.TimeoutExpired: process.kill();process.wait(timeout=3)
            outcome=124
        log=(root/(case+'.log')).read_text()
        print(log,flush=True)
        checks[case]={'status':outcome,'held_before':f'OBS {case} before releases=0 ' in log,
            'after_witness':f'OBS {case} after_destroy_witness_frame ' in log,
            'retained':f'RETENTION_OBSERVED {case}' in log,
            'released':f'RELEASE_OBSERVED {case}' in log,
            'reuse_attempted':f'REUSE_BEGIN {case}' in log,
            'reuse_frame':f'REUSE_FRAME {case}' in log,
            'complete':f'ROLE_RETIREMENT_COMPLETE {case}' in log}
        assert outcome==0 and checks[case]['held_before'] and checks[case]['after_witness'] and checks[case]['released'] and not checks[case]['retained'] and checks[case]['reuse_attempted'] and checks[case]['reuse_frame'] and checks[case]['complete'],checks[case]
(root/'result.json').write_text(json.dumps(checks,sort_keys=True)+'\n')
print('XDG_ROLE_BUFFER_RETIREMENT_NATIVE_PASS',json.dumps(checks,sort_keys=True),flush=True)
