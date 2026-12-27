#!/usr/bin/python3
"""Synthetic private PipeWire/Pulse/WirePlumber only; run inside strict bwrap."""
import json, os, pathlib, re, socket, struct, subprocess, time
root=pathlib.Path("/fixture")
assert pathlib.Path.cwd()==root and os.environ["MYWM_PRIVATE_AUDIO_TEST"]=="1"
assert os.getuid()!=0
assert pathlib.Path("/proc/self/status").read_text().split("CapEff:\t",1)[1].splitlines()[0]=="0000000000000000"
for path in ("/dev/snd","/dev/input","/dev/dri","/dev/nvidiactl","/dev/bus/usb","/home/a","/run/user","/run/dbus/system_bus_socket"):
    assert not pathlib.Path(path).exists(),path
for key,value in {"HOME":"/fixture/home","XDG_RUNTIME_DIR":"/fixture/runtime",
                  "PIPEWIRE_RUNTIME_DIR":"/fixture/runtime","PIPEWIRE_REMOTE":"pipewire-0",
                  "PULSE_SERVER":"unix:/fixture/runtime/pulse/native",
                  "DBUS_SESSION_BUS_ADDRESS":"unix:path=/fixture/runtime/bus",
                  "DBUS_SYSTEM_BUS_ADDRESS":"unix:path=/fixture/runtime/no-system-bus"}.items():
    assert os.environ.get(key)==value,key
for name in ("home","runtime","config","cache","data","state","tmp"):
    (root/name).mkdir(mode=0o700)
(root/"pulse-client.conf").write_text("autospawn = no\n")
# Installed PipeWire-Pulse defaults to module-always-sink; explicitly
# prevent even the automatic software fallback from entering this graph.
pulse_config=root/"config"/"pipewire"/"pipewire-pulse.conf.d"
pulse_config.mkdir(parents=True,mode=0o700)
(pulse_config/"00-private-fixture.conf").write_text("pulse.properties = { pulse.cmd.always-sink = false }\n")

children=[]
def launch(args,log):
    with (root/log).open("xb") as file:
        p=subprocess.Popen(args,stdin=subprocess.DEVNULL,stdout=file,stderr=subprocess.STDOUT)
    children.append(p)
    return p
def run(args):
    p=subprocess.run(args,stdin=subprocess.DEVNULL,stdout=subprocess.PIPE,stderr=subprocess.PIPE,
                     text=True,timeout=5,check=True)
    return p.stdout
def until(check,seconds=8):
    end=time.monotonic()+seconds
    while time.monotonic()<end:
        try:
            result=check()
            if result:return result
        except (OSError,subprocess.SubprocessError,ValueError):pass
        time.sleep(.05)
    raise AssertionError("private audio fixture readiness failed")
def peer(path,process):
    assert process.poll() is None
    with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as s:
        s.settimeout(.2);s.connect(path)
        pid,uid,gid=struct.unpack("3i",s.getsockopt(socket.SOL_SOCKET,socket.SO_PEERCRED,12))
        assert pid==process.pid and uid==os.getuid(),(pid,uid)
    return True
def pactl(*args):return run(["/usr/bin/pactl","-s",os.environ["PULSE_SERVER"],*args])
def inspect(target):
    text=run(["/usr/bin/wpctl","inspect",target])
    first,*lines=text.splitlines()
    match=re.fullmatch(r"id ([1-9][0-9]*), type PipeWire:Interface:Node",first.strip())
    assert match,first
    props={}
    for line in lines:
        line=line.strip().lstrip("*").strip()
        if " = " in line:
            k,v=line.split(" = ",1);props[k]=v.strip('"')
    return int(match[1]),int(props["object.serial"]),props["node.name"],props["media.class"]
def graph():
    objects=json.loads(run(["/usr/bin/pw-dump","-r","pipewire-0"]))
    nodes={}
    for item in objects:
        typ=item.get("type")
        props=item.get("info",{}).get("props",{})
        # Policy-only WirePlumber must not instantiate any hardware device.
        assert typ!="PipeWire:Interface:Device",typ
        clazz=props.get("media.class","")
        if clazz=="Audio/Sink" or clazz.startswith("Audio/Source"):
            name=props["node.name"]
            assert name not in nodes
            nodes[name]=(item["id"],int(props["object.serial"]),clazz)
    return nodes
def proof():
    nodes=graph()
    if set(nodes)!={"mywm_test_sink_a","mywm_test_sink_b","mywm_test_mic","mywm_test_mic_b"}:return None
    a,b,m,n=(nodes[k] for k in ("mywm_test_sink_a","mywm_test_sink_b","mywm_test_mic","mywm_test_mic_b"))
    assert len({a[0],b[0],m[0],n[0]})==4 and len({a[1],b[1],m[1],n[1]})==4
    assert a[2]==b[2]=="Audio/Sink" and all(x[2] in ("Audio/Source","Audio/Source/Virtual") for x in (m,n))
    return nodes
def list_names(kind):
    return {line.split()[1] for line in pactl("list","short",kind).splitlines()}
try:
    bus=launch(["/usr/bin/dbus-daemon","--session","--nofork","--address="+os.environ["DBUS_SESSION_BUS_ADDRESS"]],"dbus.log")
    pw=launch(["/usr/bin/pipewire"],"pipewire.log")
    pulse=launch(["/usr/bin/pipewire-pulse"],"pulse.log")
    until(lambda:peer("/fixture/runtime/bus",bus))
    until(lambda:peer("/fixture/runtime/pipewire-0",pw))
    until(lambda:peer("/fixture/runtime/pulse/native",pulse))
    wp=launch(["/usr/bin/wireplumber","--profile=policy"],"wireplumber.log")
    until(lambda:pactl("info"))
    # All writes below use the peer-verified private server. No user routes.
    assert not graph()
    modules=[]
    for name in ("mywm_test_sink_a","mywm_test_sink_b"):
        module=pactl("load-module","module-null-sink","sink_name="+name).strip()
        assert module.isdigit();modules.append(module)
    until(lambda:list_names("sinks")=={"mywm_test_sink_a","mywm_test_sink_b"})
    for sink,name in (("mywm_test_sink_a","mywm_test_mic"),("mywm_test_sink_b","mywm_test_mic_b")):
        module=pactl("load-module","module-remap-source","master="+sink+".monitor",
                     "source_name="+name,"remix=no").strip()
        assert module.isdigit();modules.append(module)
    nodes=until(proof)
    assert list_names("sinks")=={"mywm_test_sink_a","mywm_test_sink_b"}
    assert list_names("sources")=={"mywm_test_sink_a.monitor","mywm_test_sink_b.monitor","mywm_test_mic","mywm_test_mic_b"}
    # Only these separately identified synthetic endpoints are admitted.
    pactl("set-default-sink","mywm_test_sink_a")
    pactl("set-default-source","mywm_test_mic")
    def defaults():
        a=inspect("@DEFAULT_AUDIO_SINK@");m=inspect("@DEFAULT_AUDIO_SOURCE@")
        if a[2:]==("mywm_test_sink_a","Audio/Sink") and m[2]=="mywm_test_mic" and m[3] in ("Audio/Source","Audio/Source/Virtual"):
            assert a[:2]==nodes[a[2]][:2] and m[:2]==nodes[m[2]][:2]
            return True
        return False
    until(defaults)
    for name,value in (("mywm_test_sink_a","10%"),("mywm_test_sink_b","21%")):
        pactl("set-sink-volume",name,value);pactl("set-sink-mute",name,"0")
    for name in ("mywm_test_mic","mywm_test_mic_b"):
        pactl("set-source-volume",name,"10%");pactl("set-source-mute",name,"0")
    assert proof()==nodes and defaults()
    print("MYWM_PRIVATE_AUDIO_GRAPH_PROVEN distinct=4 no_hardware=1",flush=True)
    result=subprocess.run(["/fixture-test","--exact","audio_watch::tests::actual_private_audio_endpoints_and_events",
                           "--ignored","--test-threads=1","--nocapture"],stdin=subprocess.DEVNULL,
                          stdout=subprocess.PIPE,stderr=subprocess.STDOUT,text=True,timeout=65)
    print(result.stdout,end="",flush=True)
    assert result.returncode==0 and "test result: ok. 1 passed; 0 failed;" in result.stdout
    for marker in ("MYWM_PRIVATE_AUDIO_INDEPENDENT_BOUNDARIES_PASS","MYWM_PRIVATE_AUDIO_EXTERNAL_EVENTS_PASS",
                   "MYWM_PRIVATE_AUDIO_DEFAULT_EVENT_PASS","MYWM_PRIVATE_AUDIO_SOURCE_DEFAULT_EVENT_PASS","MYWM_PRIVATE_AUDIO_ACTUAL_PASS"):
        assert result.stdout.count(marker)==1,marker
    assert proof()==nodes
    assert inspect("@DEFAULT_AUDIO_SINK@")[2]=="mywm_test_sink_b"
    assert inspect("@DEFAULT_AUDIO_SOURCE@")[2]=="mywm_test_mic_b"
    # The active target and the inactive old sink retain independent state.
    assert re.search(r"/\s*37%",pactl("get-sink-volume","mywm_test_sink_a"))
    assert re.search(r"/\s*21%",pactl("get-sink-volume","mywm_test_sink_b"))
    assert pactl("get-source-mute","mywm_test_mic").strip()=="Mute: yes"
    assert pactl("get-source-mute","mywm_test_mic_b").strip()=="Mute: no"
    print("MYWM_PRIVATE_AUDIO_FIXTURE_PASS",flush=True)
finally:
    for p in reversed(children):
        if p.poll() is None:p.terminate()
    for p in reversed(children):
        try:p.wait(timeout=3)
        except subprocess.TimeoutExpired:p.kill();p.wait(timeout=3)
    assert all(p.poll() is not None for p in children)
    print("MYWM_PRIVATE_AUDIO_DAEMONS_RETIRED",flush=True)
