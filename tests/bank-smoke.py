"""Private nested compositor bank switch and actual keyboard ownership fixture.

Capture ownership uses pure-policy tests in visibility/hidden_imports/cast; this
nested backend has no native DRM/PipeWire share and must not claim capture pixels.
"""
import json, os, pathlib, queue, re, shutil, socket, subprocess, sys, threading, time

binary, root = map(pathlib.Path, sys.argv[1:])
runtime=root/'runtime'; home=root/'home'
for p in (runtime, home, root/'config', root/'data', root/'cache', root/'state'):
    p.mkdir(mode=0o700, exist_ok=True)
assert not pathlib.Path('/dev/dri').exists() and not pathlib.Path('/dev/nvidiactl').exists()
configured=int(os.environ.get('MYWM_TEST_WORKSPACES_PER_BANK','10'))
assert 10<=configured<=256
if configured!=10:
    config=root/'config/mywm';config.mkdir(mode=0o700,exist_ok=True)
    (config/'workspaces.conf').write_text(f'workspaces_per_bank = {configured}\n')
weston_prefix=os.environ.get('MYWM_TEST_WESTON_PREFIX')
if weston_prefix:
    base=pathlib.Path(weston_prefix); backend=next((base/'lib').rglob('headless-backend.so')); modules=backend.parent
    weston_bin=base/'bin/weston'
else:
    weston_bin=shutil.which('weston'); assert weston_bin, 'private Weston required'
env=dict(os.environ, HOME=str(home), XDG_RUNTIME_DIR=str(runtime), XDG_CONFIG_HOME=str(root/'config'),
    XDG_DATA_HOME=str(root/'data'), XDG_CACHE_HOME=str(root/'cache'), XDG_STATE_HOME=str(root/'state'),
    DBUS_SESSION_BUS_ADDRESS=f'unix:path={runtime}/no-session-bus', DBUS_SYSTEM_BUS_ADDRESS=f'unix:path={runtime}/no-system-bus',
    LIBGL_ALWAYS_SOFTWARE='1', LP_NUM_THREADS='1', __EGL_VENDOR_LIBRARY_FILENAMES='/usr/share/glvnd/egl_vendor.d/50_mesa.json')
for key in ('DISPLAY','WAYLAND_DISPLAY','WAYLAND_SOCKET','MYWM_LAUNCH_WORKSPACE','MYWM_DISABLE_VISIBILITY'):
    env.pop(key,None)
processes=[]
def launch(command, environment, **kwargs):
    p=subprocess.Popen(command, env=environment, **kwargs); processes.append(p); return p

def wait(predicate, timeout=8):
    deadline=time.monotonic()+timeout
    while time.monotonic()<deadline:
        result=predicate()
        if result:return result
        time.sleep(.03)
    raise AssertionError('bank fixture timeout')
def lines(proc):
    q=queue.Queue()
    def read():
        for line in proc.stdout:q.put(line.strip())
        q.put(None)
    threading.Thread(target=read,daemon=True).start();return q
def get(q,what):
    line=q.get(timeout=6);assert line and line.startswith(what),(what,line);return line.split()
try:
    we=dict(env)
    if weston_prefix:
        we.update(LD_LIBRARY_PATH=f'{base}/lib:{base}/lib/weston',
          WESTON_MODULE_MAP=f'headless-backend.so={backend};pixman-renderer.so={modules}/pixman-renderer.so;kiosk-shell.so={base}/lib/weston/kiosk-shell.so')
    launch([weston_bin,'--backend=headless','--renderer=pixman','--shell=kiosk','--socket=bank-parent','--width=1280','--height=720','--no-config','--idle-time=0',f'--log={root}/weston.log'],we,stdout=open(root/'weston-start.log','w'),stderr=subprocess.STDOUT)
    wait(lambda:(runtime/'bank-parent').is_socket())
    launch([binary],dict(env,WAYLAND_DISPLAY='bank-parent'),stdout=open(root/'wm.log','w'),stderr=subprocess.STDOUT)
    def ctl_ready():
        m=re.search(r'mywm nested socket: ([^\s]+)',(root/'wm.log').read_text(errors='replace'))
        return m.group(1) if m and (runtime/f'mywm-{m.group(1)}.ctl').is_socket() else None
    display=wait(ctl_ready,12);ctl=runtime/f'mywm-{display}.ctl'
    clientenv=dict(env,WAYLAND_DISPLAY=display)
    def request(action,**kwargs):
        with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as s:
            s.settimeout(3);s.connect(str(ctl));s.sendall(json.dumps(dict(action=action,**kwargs)).encode()+b'\n');return json.loads(s.makefile().readline())
    def ipc(action,**kwargs):
        reply=request(action,**kwargs);assert reply['ok'],reply;return reply['result']
    def windows():return {w['id']:w for w in ipc('windows')}
    def row(id):return windows()[id]
    def status(bank,slot):
        expect=slot-1+(5 if bank=='special' else 0) if slot<=5 else 2*(slot-1)+(bank=='special')
        actual=ipc('status');assert actual['workspaces_per_bank']==configured,actual
        assert (actual['bank'],actual['slot'],actual['workspace'])==(bank,slot,expect),actual
    def key(*codes):
        ipc('input_sequence', events=[dict(action='key',code=c,pressed=True) for c in codes]+[dict(action='key',code=c,pressed=False) for c in reversed(codes)])
    def slot(n): key(125,n+1 if n<10 else 11) # evdev KEY_1=2 ... KEY_0=11
    def bank(): key(125,31) # KEY_S
    def move_bank(): key(125,42,31) # LEFTMETA+LEFTSHIFT+S
    def client():
        p=launch([root/'client','6'],clientenv,stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=open(root/'client.err','a'),text=True,bufsize=1)
        q=lines(p);assert get(q,'READY')[1]=='6';return p,q
    def cmd(c,action,i=0):
        p,q=c;p.stdin.write(f'{action} {i}\n');p.stdin.flush()
        values=get(q,'DONE '+action)
        fields=['index','suspended','activated','configs','changes','frames','releases','attaches','width','height','keyboard_focus','test_keys']
        assert len(values[2:])==len(fields),values
        return dict(zip(fields,map(int,values[2:])))
    def make():
        c=client();before=set(windows());cmd(c,'make');new=wait(lambda:set(windows())-before);assert len(new)==1,new
        id=new.pop();wait(lambda:row(id)['rect']);return c,id
    def metadata(id,bank,slot,visible,focused=False):
        w=row(id);expected=slot-1+(5 if bank=='special' else 0) if slot<=5 else 2*(slot-1)+(bank=='special')
        assert (w['bank'],w['slot'],w['workspace'])==(bank,slot,expected),w
        assert (w['rect'] is not None)==visible,w
        if not visible or focused:assert w['focused']==focused,w
    def key_focus(c,want):return wait(lambda:(v if bool((v:=cmd(c,'status'))['keyboard_focus'])==want else None))
    def press_a():key(30)
    # Opt-in regression only; use the same real client, keyboard, IPC and
    # native role path. A hidden existing client may create another xdg
    # toplevel in its original bank before attaching its first buffer.
    if os.environ.get('MYWM_TEST_BANK_PENDING_FOCUS')=='1':
        status('normal',1); a,aid=make();key_focus(a,True)
        bank();status('special',1);key_focus(a,False)
        before=set(windows());pending=cmd(a,'make-deferred',1)
        assert pending['configs']>0 and pending['attaches']==0 and not pending['keyboard_focus'],pending
        new=wait(lambda:set(windows())-before);assert len(new)==1,new
        pid=new.pop();metadata(pid,'normal',1,False)
        bank();status('normal',1);key_focus(a,True)
        assert cmd(a,'status',1)['attaches']==0 and not cmd(a,'status',1)['keyboard_focus']
        before=cmd(a,'status')['test_keys'];press_a()
        wait(lambda:cmd(a,'status')['test_keys']==before+1)
        assert cmd(a,'status',1)['test_keys']==0
        print('BANK_PENDING_BUFFER_FOCUS_PASS original buffered window receives keyboard after bank return; pending toplevel stays unfocused',flush=True)
        sys.exit(0)
    status('normal',1); a,aid=make();key_focus(a,True)
    slot(3);status('normal',3);metadata(aid,'normal',1,False);key_focus(a,False)
    b,bid=make();key_focus(b,True)
    slot(1);status('normal',1);key_focus(a,True)
    slot(1);status('normal',3);key_focus(b,True) # repeated slot returns to previous normal slot
    bank();status('special',1);key_focus(b,False)
    slot(4);status('special',4);c,cid=make();key_focus(c,True)
    slot(2);status('special',2);key_focus(c,False)
    slot(2);status('special',4);key_focus(c,True) # independent previous special slot
    bank();status('normal',3);key_focus(b,True)
    before=[cmd(client,'status')['test_keys'] for client in (a,b,c)]
    press_a();wait(lambda:cmd(b,'status')['test_keys']==before[1]+1)
    assert cmd(a,'status')['test_keys']==before[0] and cmd(c,'status')['test_keys']==before[2]
    metadata(cid,'special',4,False);metadata(bid,'normal',3,True,True)
    slot(1);status('normal',1);key_focus(a,True)
    bank();status('special',4);key_focus(c,True)
    move_bank();status('special',4) # empty source must not follow the moved window
    metadata(cid,'normal',1,False);metadata(aid,'normal',1,False);metadata(bid,'normal',3,False)
    for client in (a,b,c):key_focus(client,False)
    before=[cmd(client,'status')['test_keys'] for client in (a,b,c)]
    press_a();assert [cmd(client,'status')['test_keys'] for client in (a,b,c)]==before
    bank();status('normal',1);metadata(cid,'normal',1,True);metadata(aid,'normal',1,True)
    ipc('focus',id=cid);key_focus(c,True);key_focus(a,False)
    before=[cmd(client,'status')['test_keys'] for client in (a,b,c)]
    press_a();wait(lambda:cmd(c,'status')['test_keys']==before[2]+1)
    assert cmd(a,'status')['test_keys']==before[0] and cmd(b,'status')['test_keys']==before[1]
    assert not request('workspace',workspace=2*configured)['ok'];assert not request('workspace',workspace=0,slot=1)['ok']
    key(125,42,11);status('normal',10);metadata(cid,'normal',10,True,True) # Super+Shift+0 follows
    key(125,29,2);status('normal',10);metadata(cid,'normal',1,False) # move without follow
    slot(1);status('normal',1);ipc('focus',id=cid);key_focus(c,True)
    key(125,29,11);status('normal',1);metadata(cid,'normal',10,False) # Super+Ctrl+0
    slot(10);status('normal',10);key_focus(c,True);bank();status('special',4);slot(10);status('special',10);bank();status('normal',10)
    ipc('workspace',workspace=5);status('special',1) # legacy IPC numeric ID keeps bank
    ipc('workspace',workspace=18);status('normal',10)
    ipc('workspace',bank='special',slot=9);status('special',9)
    slot(10);status('special',10)
    ipc('workspace',bank='special',slot=4);status('special',4)
    ipc('workspace',slot=2);status('special',2)
    if configured>10:
        ipc('workspace',bank='normal',slot=configured);status('normal',configured)
        bank();status('special',2)
        ipc('workspace',slot=configured);status('special',configured)
        bank();status('normal',configured)
        assert not request('workspace',slot=configured+1)['ok']
        # Real private drawer pointer input: the pager changes only the
        # display page until a number is clicked. Use actual output geometry.
        ipc('workspace',bank='normal',slot=1);status('normal',1)
        key(125,30) # Super+A opens drawer
        output=ipc('outputs')[0]['rect'];ox,oy,ow,oh=output
        fit=min(ow/1090,oh/790,1)
        def header_click(x):
            ipc('pointer',x=round(ox+ow/2+(x-200)*fit),y=round(oy+48*fit))
            ipc('input_sequence',events=[dict(action='button',code=272,pressed=True),dict(action='button',code=272,pressed=False)])
        header_click(337);status('normal',1) # page forward stays on current workspace
        header_click(140);status('normal',11)
        bank();status('special',configured)
    print(f'BANK_WAYLAND_PASS count={configured} independent selection and previous slots, ten number keys, cross-bank move, actual keyboard delivery and hidden metadata',flush=True)
    print('BANK_CAPTURE_LIMITATION nested software compositor has no native DRM/PipeWire share; use capture policy unit tests, not this fixture as capture evidence',flush=True)
finally:
    for p in reversed(processes):
        if p.poll() is None:p.terminate()
    for p in reversed(processes):
        try:p.wait(timeout=3)
        except subprocess.TimeoutExpired:p.kill();p.wait()
