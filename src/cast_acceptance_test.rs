//! Real Share routing + existing C producer, private synthetic receivers.
//! No renderer, KMS, user data or Portal session. Only invoked inside the
//! isolated fixture with a private PipeWire daemon and dbus-run-session.
use super::*;
use std::{io::{BufRead, BufReader, Write}, path::Path as FsPath, process::{Child, ChildStdout, Command, Stdio}, thread};

const SIDE: u32 = 16;
const COLORS: [[u8; 4]; 3] = [[0xe1,0x17,0x39,0xff], [0x26,0x6a,0xed,0xff], [0x32,0xd1,0x45,0xff]];
fn pixels(kind: usize) -> Vec<u8> { COLORS[kind].repeat((SIDE*SIDE) as usize) }
fn wait<T>(mut f: impl FnMut() -> Option<T>) -> T {
    let until=Instant::now()+Duration::from_secs(4);
    loop {
        if let Some(value)=f(){return value;}
        assert!(Instant::now()<until,"private capture test timed out");
        thread::sleep(Duration::from_millis(20));
    }
}
fn node(active: &Active) -> Option<u32> {
    let mut id=u32::MAX;
    let status=unsafe {cast_status(active.stream.0.as_ptr(),&mut id)};
    (status>=0 && id!=u32::MAX).then_some(id)
}
fn dummy_active(bank: WorkspaceBank,bus:&Connection) -> (Active, async_channel::Receiver<Answer>,Arc<AtomicBool>) {
    let (answer,rx)=async_channel::bounded(1);
    let closed=Arc::new(AtomicBool::new(false));
    let path=OwnedObjectPath::try_from(match bank {
        WorkspaceBank::Normal=>"/mywm/test/normal",
        WorkspaceBank::Special=>"/mywm/test/special",
    }).unwrap();
    let now=Instant::now();
    let a=Active {
        bank, blocked:false, source:Source::Display,
        stream:Stream(NonNull::new(unsafe {cast_create(SIDE,SIDE)}).expect("private producer")),
        size:(SIDE as i32,SIDE as i32).into(),
        prompt:Prompt {bank,types:1,app:"synthetic capture test".into(),path,bus:bus.clone(),closed:closed.clone(),answer,since:now},
        started:now,ready:false,last:now,dirty:true,
    };
    (a,rx,closed)
}
struct ReceiverProbe {child:Child, out:BufReader<ChildStdout>}
impl ReceiverProbe {
    fn start() -> (Self,[u32;2]) {
        let path=std::env::var_os("MYWM_CAST_RECEIVER_PROBE").expect("run the private fixture");
        let mut child=Command::new(path).arg("receivers").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let out=BufReader::new(child.stdout.take().unwrap());
        let mut probe=Self{child,out};let ids=probe.read::<2>("RECEIVERS");(probe,ids)
    }
    fn read<const N: usize>(&mut self,what:&str)->[u32;N] {
        let mut line=String::new();assert!(self.out.read_line(&mut line).unwrap()>0,"receiver exited");
        let mut parts=line.split_whitespace();assert_eq!(parts.next(),Some(what),"unexpected receiver reply {line}");
        let v:Vec<u32>=parts.map(|p|p.parse().unwrap()).collect();v.try_into().expect("receiver field count")
    }
    fn counts(&mut self)->[u32;8] {
        self.child.stdin.as_mut().unwrap().write_all(b"counts\n").unwrap();self.read("COUNTS")
    }
}
impl Drop for ReceiverProbe {
    fn drop(&mut self) {
        // A failed assertion must not leave test consumers and links alive.
        if let Some(mut input)=self.child.stdin.take(){let _=input.write_all(b"quit\n");}
        let _=self.child.kill();let _=self.child.wait();
    }
}
fn number(v:&serde_json::Value)->Option<u32>{v.as_u64().and_then(|n|n.try_into().ok()).or_else(||v.as_str()?.parse().ok())}
fn link_ports(ids:[u32;4]) {
    let ports=wait(|| {
        let dump=Command::new("pw-dump").args(["-r","mywm-test-cast"]).output().ok()?;
        if !dump.status.success(){return None;}
        let value:serde_json::Value=serde_json::from_slice(&dump.stdout).ok()?;
        let mut ports=[None;4];
        for obj in value.as_array()? {
            if obj["type"].as_str()!=Some("PipeWire:Interface:Port"){continue;}
            let props=&obj["info"]["props"];
            let Some(node)=number(&props["node.id"]) else {continue;};
            let Some(i)=ids.iter().position(|&id|id==node) else {continue;};
            if props["port.direction"].as_str()!=Some(if i<2{"out"}else{"in"}){continue;}
            assert!(ports[i].is_none(),"unexpected duplicate video port for {node}");
            ports[i]=number(&obj["id"]);
        }
        Some([ports[0]?,ports[1]?,ports[2]?,ports[3]?])
    });
    for (out,recv) in [(ports[0],ports[2]),(ports[1],ports[3])] {
        assert!(Command::new("pw-link").args(["-r","mywm-test-cast","-w",&out.to_string(),&recv.to_string()]).status().unwrap().success());
    }
}
fn separate(c:[u32;8]) {
    // Normal may only ever receive old Normal red or resumed Normal green;
    // Special may only receive blue. Neither can receive corrupt pixels.
    assert_eq!([c[1],c[3],c[4],c[6],c[7]],[0;5],"cross-bank/corrupt received colors {c:?}");
}
fn wait_streaming(share:&mut Share,size:Size<i32,Physical>) {
    wait(||share.tick(size,true).then_some(()));
}
fn stale(share:&mut Share,bank:WorkspaceBank,color:usize) {
    // Repeated wrong-tag attempts while the real PipeWire stream has ample
    // available output buffers. Do not mask a bug by immediately overwriting
    // the wrong buffer with valid pixels before the consumer runs.
    for _ in 0..15 {
        share.send(pixels(color),Some(bank));thread::sleep(Duration::from_millis(20));
    }
}

#[test]
#[ignore = "requires private run-cast-stream-fixture.sh with prebuilt unit-test binary"]
fn synthetic_live_share_boundary() {
    use WorkspaceBank::{Normal,Special};
    assert_eq!(std::env::var("MYWM_PRIVATE_CAST_TEST").as_deref(),Ok("1"));
    assert_eq!(std::env::var("PIPEWIRE_REMOTE").as_deref(),Ok("mywm-test-cast"));
    let runtime=std::env::var("XDG_RUNTIME_DIR").unwrap();
    assert!(runtime.starts_with("/tmp/mywm-cast-"));
    assert_eq!(std::env::var("PIPEWIRE_RUNTIME_DIR").as_deref(),Ok(runtime.as_str()));
    assert!(!FsPath::new("/dev/dri").exists()&&!FsPath::new("/dev/snd").exists());
    assert!(FsPath::new(&runtime).join("mywm-test-cast").exists());
    let bus=zbus::blocking::Connection::session().expect("private dbus-run-session").into_inner();
    let mut share=Share::default();
    let (normal,nready,nclosed)=dummy_active(Normal,&bus);share.active=Some(normal);
    let normal_id=wait(||node(share.active.as_ref().unwrap()));
    assert!(!share.active.as_ref().unwrap().ready);
    // Park before the portal receives readiness. A stale frame from the
    // previous physical bank must not be submitted even in this interval.
    share.set_bank(Some(Special));
    assert!(share.active.is_none()&&share.parked[0].is_some());
    assert!(!share.parked[0].as_ref().unwrap().ready);
    assert!(share.take_fresh_needed());
    share.send(pixels(0),Some(Normal));
    let (special,sready,sclosed)=dummy_active(Special,&bus);share.active=Some(special);
    let special_id=wait(||node(share.active.as_ref().unwrap()));assert_ne!(normal_id,special_id);
    let (mut probe,[normal_rx,special_rx])=ReceiverProbe::start();
    link_ports([normal_id,special_id,normal_rx,special_rx]);
    let size=(SIDE as i32,SIDE as i32).into();
    wait_streaming(&mut share,size);
    assert_eq!(sready.try_recv().unwrap().unwrap().0,special_id);
    // The physical render from Normal may have been queued before Super+S;
    // feed those stale bytes and their source-bank tag into the real send gate.
    stale(&mut share,Normal,0);
    let initial=probe.counts();separate(initial);assert_eq!([initial[0],initial[2],initial[5]],[0;3],"parked data before legitimate push");
    wait(||{
        share.tick_parked();share.send(pixels(1),Some(Special));
        let c=probe.counts();separate(c);assert_eq!(c[0]+c[2],0);
        (c[5]>=2).then_some(())
    });
    let n_answer=wait(||{share.tick_parked();nready.try_recv().ok().flatten()});assert_eq!(n_answer.0,normal_id);
    share.update_display_safe(false);assert!(!share.live_active());
    // Correct bank, but a blocked display (e.g. stale global overlay) is
    // still forbidden. Green is deliberately not a valid Special color.
    stale(&mut share,Special,2);separate(probe.counts());
    share.update_display_safe(true);assert!(share.take_fresh_needed());
    let before=probe.counts()[5];
    wait(||{share.send(pixels(1),Some(Special));let c=probe.counts();separate(c);(c[5]>before).then_some(())});
    share.set_bank(Some(Normal));assert!(share.take_fresh_needed());
    assert_eq!(node(share.active.as_ref().unwrap()),Some(normal_id));
    assert_eq!(node(share.parked[1].as_ref().unwrap()),Some(special_id));
    wait_streaming(&mut share,size);
    stale(&mut share,Special,1);separate(probe.counts());
    wait(||{share.send(pixels(2),Some(Normal));let c=probe.counts();separate(c);(c[2]>=2).then_some(())});
    share.set_bank(Some(Special));assert!(share.take_fresh_needed());
    assert_eq!(node(share.active.as_ref().unwrap()),Some(special_id));
    assert_eq!(node(share.parked[0].as_ref().unwrap()),Some(normal_id));
    wait_streaming(&mut share,size);
    stale(&mut share,Normal,2);separate(probe.counts());
    let before=probe.counts()[5];
    wait(||{share.send(pixels(1),Some(Special));let c=probe.counts();separate(c);(c[5]>before).then_some(())});
    // Suppress unrelated portal Closed emission for these synthetic prompts.
    nclosed.store(true,Ordering::Release);sclosed.store(true,Ordering::Release);share.stop_all();
    assert!(!share.any_active());
    println!("SHARE_PIPEWIRE_BOUNDARY_PASS actual receivers normal={normal_id} special={special_id}");
}
