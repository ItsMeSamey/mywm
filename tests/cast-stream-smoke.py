"""Private PipeWire daemon with two manually linked production stream probes.
No live screens, no portals, no KMS, no session manager, no hardware. Pure
Share routing guard tests remain necessary for the pending-DRM bank switch.
"""
import json, os, pathlib, select, subprocess, sys, time
root=pathlib.Path(sys.argv[1]).resolve()
assert not pathlib.Path('/dev/dri').exists() and not pathlib.Path('/dev/snd').exists()
for name in ('runtime','home','config','data','cache','state','daemon-config'):
    (root/name).mkdir(mode=0o700,exist_ok=True)
runtime=root/'runtime'; remote='mywm-test-cast'
# Explicit private config only: no discovery daemons, hardware, rtkit or
# context.exec commands. The producer nodes are real PipeWire video drivers.
(root/'daemon-config'/'fixture.conf').write_text('''
context.properties = { core.daemon = true core.name = mywm-test-cast }
context.spa-libs = { support.* = support/libspa-support }
context.modules = [
    { name = libpipewire-module-protocol-native }
    { name = libpipewire-module-metadata }
    { name = libpipewire-module-spa-node-factory }
    { name = libpipewire-module-client-node }
    { name = libpipewire-module-access }
    { name = libpipewire-module-adapter }
    { name = libpipewire-module-link-factory }
]
context.objects = [
    { factory = spa-node-factory args = { factory.name = support.node.driver node.name = Dummy-Driver priority.driver = 20000 } }
]
''')
env=dict(os.environ, HOME=str(root/'home'), XDG_RUNTIME_DIR=str(runtime), PIPEWIRE_RUNTIME_DIR=str(runtime), PIPEWIRE_REMOTE=remote,
         XDG_CONFIG_HOME=str(root/'config'), XDG_DATA_HOME=str(root/'data'), XDG_CACHE_HOME=str(root/'cache'), XDG_STATE_HOME=str(root/'state'),
         DBUS_SESSION_BUS_ADDRESS=f'unix:path={runtime}/no-session-bus', DBUS_SYSTEM_BUS_ADDRESS=f'unix:path={runtime}/no-system-bus')
# Never let inherited session endpoints/config overrides escape private scope.
for key in ('DISPLAY','WAYLAND_DISPLAY','WAYLAND_SOCKET','PIPEWIRE_CONFIG_DIR','PIPEWIRE_CONFIG_NAME','PIPEWIRE_CORE','PIPEWIRE_PROPS','PIPEWIRE_MODULE_DIR','PIPEWIRE_NO_CONFIG','PIPEWIRE_QUANTUM','PIPEWIRE_LATENCY','PIPEWIRE_NODE'):
    env.pop(key,None)
processes=[]
def launch(args,environment,**kwargs):
    p=subprocess.Popen(args,env=environment,**kwargs);processes.append(p);return p
def wait(predicate,timeout=8):
    end=time.monotonic()+timeout
    while time.monotonic()<end:
        result=predicate()
        if result:return result
        time.sleep(.05)
    raise AssertionError('private PipeWire fixture timed out; inspect daemon/probe logs')
try:
    daemon=launch(['pipewire','-c','fixture.conf'],dict(env,PIPEWIRE_CONFIG_DIR=str(root/'daemon-config')),stdout=open(root/'daemon.log','w'),stderr=subprocess.STDOUT)
    wait(lambda:daemon.poll() is None and (runtime/remote).is_socket())
    probe=launch([root/'probe'],env,stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=open(root/'probe.err','w'),text=True,bufsize=1)
    def nodes():
        ready,_,_=select.select([probe.stdout],[],[],0)
        if not ready:return None
        line=probe.stdout.readline();assert line.startswith('NODES '),line;return tuple(map(int,line.split()[1:]))
    an,bn,xn,yn=wait(nodes);assert len({an,bn,xn,yn})==4
    def port_ids():
        dump=subprocess.run(['pw-dump','-r',remote],env=env,check=True,capture_output=True,text=True,timeout=3)
        objects=json.loads(dump.stdout)
        ports={}
        for obj in objects:
            if obj.get('type')!='PipeWire:Interface:Port':continue
            props=obj.get('info',{}).get('props',{});node=int(props.get('node.id',-1));direction=props.get('port.direction')
            if node in (an,bn,xn,yn):ports.setdefault((node,direction),[]).append(obj['id'])
        keys=((an,'out'),(bn,'out'),(xn,'in'),(yn,'in'))
        if all(len(ports.get(k,[]))==1 for k in keys):return tuple(ports[k][0] for k in keys)
        return None
    ap,bp,xp,yp=wait(port_ids)
    for out,inp in ((ap,xp),(bp,yp)):
        subprocess.run(['pw-link','-r',remote,'-w',str(out),str(inp)],env=env,check=True,timeout=4)
    stdout,_=probe.communicate('go\n',timeout=15);print(stdout,end='',flush=True)
    assert probe.returncode==0 and 'PIPEWIRE_SYNTHETIC_STREAMS_PASS' in stdout,(probe.returncode,(root/'probe.err').read_text())
    print('CAPTURE_LIMITATION actual stream buffers only; pending DRM/source bank boundary requires Share routing tests',flush=True)
finally:
    for p in reversed(processes):
        if p.poll() is None:p.terminate()
    for p in reversed(processes):
        try:p.wait(timeout=3)
        except subprocess.TimeoutExpired:p.kill();p.wait()
