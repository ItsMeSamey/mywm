//! Optional event-driven Pulse compatibility notifications. The actual
//! commands and exact receipts still use the existing WirePlumber worker.
use mywm::ui::Control;
use std::{io::{self,BufRead,BufReader},os::unix::process::CommandExt,process::{Command,Stdio},time::{Duration,Instant}};

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
enum Event{Sink(bool),Source(bool),Both}
fn event(line:&[u8])->Option<Event>{
    let line=std::str::from_utf8(line).ok()?.trim();
    let mut fields=line.split_whitespace();
    if fields.next()!=Some("Event"){return None;}
    let topology=match fields.next()?{"'change'"=>false,"'new'"|"'remove'"=>true,_=>return None};
    if fields.next()!=Some("on"){return None;}
    let object=fields.next()?;
    let id=fields.next()?.strip_prefix('#')?;
    if id.is_empty()||!id.bytes().all(|b|b.is_ascii_digit())||fields.next().is_some(){return None;}
    match object{"sink"=>Some(Event::Sink(topology)),"source"=>Some(Event::Source(topology)),
        "server"=>Some(Event::Both),_=>None}
}
fn consume(mut reader:impl BufRead,mut notify:impl FnMut(Event))->io::Result<()>{
    // pactl emits tiny fixed event records; cap all lines even on a broken
    // pipe. Never retain or log device names, metadata or unrelated text.
    let mut line=[0u8;256];let mut len=0;let mut overflow=false;
    loop{
        let bytes=reader.fill_buf()?;
        if bytes.is_empty(){return Ok(());}
        let n=bytes.len();
        for &b in bytes{
            if b==b'\n'{
                if !overflow{if let Some(e)=event(&line[..len]){notify(e);}}
                len=0;overflow=false;
            }else if len<line.len(){line[len]=b;len+=1;}else{overflow=true;}
        }
        reader.consume(n);
    }
}
// One supervisor per compositor. It waits indefinitely (no timer, no
// polling or child) after the existing bounded subscribe reconnect burst.
// A successful explicit audio receipt can supply exactly one new burst.
use std::sync::{Arc,Mutex,mpsc::{self,SyncSender,Receiver}};
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
enum WatchState{Watching,Exhausted,Requested}
pub(crate) struct Rearm{
    state:Arc<Mutex<WatchState>>,
    wake:SyncSender<()>,
}
pub(crate) struct Supervisor{
    state:Arc<Mutex<WatchState>>,
    wake:Receiver<()>,
}
pub(crate) fn lifecycle()->(Rearm,Supervisor){
    let state=Arc::new(Mutex::new(WatchState::Watching));
    let (tx,rx)=mpsc::sync_channel(1);
    (Rearm{state:state.clone(),wake:tx},Supervisor{state,wake:rx})
}
impl Rearm{
    // Called only for successful current explicit hardware receipts, never
    // the observer's own refreshes. A request during an active/bounded
    // retry burst is deliberately not saved for later.
    pub(crate) fn successful_explicit_receipt(&self)->bool{
        let mut state=self.state.lock().unwrap();
        if *state!=WatchState::Exhausted{return false;}
        if self.wake.try_send(()).is_err(){return false;}
        *state=WatchState::Requested;
        true
    }
}
impl Supervisor{
    fn exhausted(&self){*self.state.lock().unwrap()=WatchState::Exhausted;}
    fn wait(&self)->bool{
        if self.wake.recv().is_err(){return false;}
        let mut state=self.state.lock().unwrap();
        debug_assert_eq!(*state,WatchState::Requested);
        *state=WatchState::Watching;
        true
    }
    pub(crate) fn run(self,mut refresh:impl FnMut(Control,bool)){
        loop{
            watch(&mut refresh);
            self.exhausted();
            // Sender belongs to the event-loop receipt handler. Its
            // destruction retires an idle supervisor; an active direct
            // child still has the existing compositor parent-death fence.
            if !self.wait(){return;}
        }
    }
}
pub(crate) fn watch(mut refresh:impl FnMut(Control,bool)){
    refresh(Control::Volume,true);refresh(Control::Microphone,true);
    let mut failures=0;
    loop{
        let parent=std::process::id();
        let mut command=Command::new("/usr/bin/pactl");
        command.arg("subscribe").env("LC_ALL","C").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
        // This is our own direct child. Parent death must retire it even
        // if the compositor exits before the server closes the stream.
        unsafe{command.pre_exec(move||{
            if libc::prctl(libc::PR_SET_PDEATHSIG,libc::SIGTERM as libc::c_ulong,0,0,0)!=0{return Err(io::Error::last_os_error());}
            if libc::getppid()!=parent as libc::pid_t{return Err(io::Error::from_raw_os_error(libc::ECHILD));}
            Ok(())
        });}
        let Ok(mut child)=command.spawn()else{return;}; // optional existing tool
        let started=Instant::now();
        // A reconnect may successfully subscribe without an initial event.
        // Read both endpoints once through the same coalescing worker.
        refresh(Control::Volume,true);refresh(Control::Microphone,true);
        if let Some(stdout)=child.stdout.take(){
            let _=consume(BufReader::new(stdout),|e|match e{
                Event::Sink(topology)=>refresh(Control::Volume,topology),
                Event::Source(topology)=>refresh(Control::Microphone,topology),
                Event::Both=>{refresh(Control::Volume,true);refresh(Control::Microphone,true);}
            });
        }
        // No broad process lookup or signal. Child is ours and not reaped.
        let _=child.kill();let _=child.wait();
        // Real subscription loss or server restart invalidates both
        // endpoints. Retry only a bounded reconnect burst, never poll
        // missing audio indefinitely. Panel/hotkey reads remain available.
        refresh(Control::Volume,true);refresh(Control::Microphone,true);
        if started.elapsed()>=Duration::from_secs(30){failures=0;}
        failures+=1;if failures>3{return;}
        std::thread::sleep(Duration::from_secs(1u64<<(failures-1)));
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]
    fn subscription_parses_only_bounded_endpoint_events(){
        let mut input=b"Event 'change' on sink #12\nEvent 'new' on source #8\nEvent 'remove' on sink #12\nEvent 'change' on server #0\nEvent 'change' on sink-input #12\nEvent 'change' on source-output #4\n".to_vec();
        input.extend(std::iter::repeat(b'x').take(300));input.extend(b"Event 'change' on sink #1\n");
        input.extend(b"Event 'change' on source #8\nEvent 'change' on sink #bad\n");
        let mut got=vec![];consume(BufReader::new(input.as_slice()),|e|got.push(e)).unwrap();
        assert_eq!(got,vec![Event::Sink(false),Event::Source(true),Event::Sink(true),Event::Both,Event::Source(false)]);
    }

    #[test]
    fn exhausted_subscription_rearms_once_and_waits_without_polling(){
        let (rearm,supervisor)=lifecycle();
        assert!(!rearm.successful_explicit_receipt());
        assert!(matches!(supervisor.wake.try_recv(),Err(mpsc::TryRecvError::Empty)));
        supervisor.exhausted();
        assert!(rearm.successful_explicit_receipt());
        assert!(!rearm.successful_explicit_receipt());
        assert!(supervisor.wait());
        assert_eq!(*supervisor.state.lock().unwrap(),WatchState::Watching);
        assert!(!rearm.successful_explicit_receipt());
        assert!(matches!(supervisor.wake.try_recv(),Err(mpsc::TryRecvError::Empty)));
        supervisor.exhausted();
        assert_eq!(*supervisor.state.lock().unwrap(),WatchState::Exhausted);
        drop(rearm);
        assert!(!supervisor.wait());
    }

    // Exact binary harness only, launched by the private audio fixture.
    // Never run this against the desktop; the outer runner also proves
    // server peer PIDs and a wholly synthetic graph before admission.
    #[test]
    #[ignore = "requires the isolated synthetic PipeWire fixture"]
    fn actual_private_audio_endpoints_and_events() {
        use mywm::controls::{audio_request,AudioAction};
        use std::{path::Path,sync::mpsc,thread,time::Duration};
        assert_eq!(std::env::var("MYWM_PRIVATE_AUDIO_TEST").as_deref(),Ok("1"));
        for (key,value) in [("HOME","/fixture/home"),("XDG_RUNTIME_DIR","/fixture/runtime"),
            ("PIPEWIRE_RUNTIME_DIR","/fixture/runtime"),("PIPEWIRE_REMOTE","pipewire-0"),
            ("PULSE_SERVER","unix:/fixture/runtime/pulse/native"),
            ("DBUS_SESSION_BUS_ADDRESS","unix:path=/fixture/runtime/bus"),
            ("DBUS_SYSTEM_BUS_ADDRESS","unix:path=/fixture/runtime/no-system-bus")] {
            assert_eq!(std::env::var(key).as_deref(),Ok(value),"{key}");
        }
        assert_eq!(std::env::current_dir().unwrap(),Path::new("/fixture"));
        for path in ["/dev/snd","/dev/input","/dev/dri","/dev/nvidiactl","/dev/bus/usb","/home/a","/run/user","/run/dbus/system_bus_socket"] {
            assert!(!Path::new(path).exists(),"{path}");
        }
        fn command(cmd:&str,args:&[&str])->String {
            let out=Command::new("/usr/bin/timeout").args(["--kill-after=1s","4s",cmd]).args(args)
                .env("LC_ALL","C").output().unwrap();
            assert!(out.status.success(),"private command {cmd} failed: {}",out.status);
            String::from_utf8(out.stdout).unwrap()
        }
        fn default_identity(target:&str,name:&str,kind:&str)->(u32,u64) {
            let text=command("/usr/bin/wpctl",&["inspect",target]);
            let first=text.lines().next().unwrap().trim();
            let id=first.strip_prefix("id ").unwrap().strip_suffix(", type PipeWire:Interface:Node").unwrap().parse::<u32>().unwrap();
            let mut props=std::collections::HashMap::new();
            for line in text.lines().skip(1) {
                if let Some((k,v))=line.trim().trim_start_matches('*').trim().split_once(" = "){
                    props.insert(k,v.trim_matches('"'));
                }
            }
            assert_eq!(props.get("node.name"),Some(&name));
            let class=props["media.class"];
            assert!(class==kind||(kind=="Audio/Source"&&class=="Audio/Source/Virtual"));
            let serial=props["object.serial"].parse::<u64>().unwrap();
            assert!(id>0&&serial>0);
            (id,serial)
        }
        let sink="@DEFAULT_AUDIO_SINK@";
        let mic="@DEFAULT_AUDIO_SOURCE@";
        let a=default_identity(sink,"mywm_test_sink_a","Audio/Sink");
        let m=default_identity(mic,"mywm_test_mic","Audio/Source");
        assert!(a.0!=m.0&&a.1!=m.1);
        for (list,expected) in [("sinks",vec!["mywm_test_sink_a","mywm_test_sink_b"]),
            ("sources",vec!["mywm_test_mic","mywm_test_sink_a.monitor","mywm_test_sink_b.monitor"])] {
            let text=command("/usr/bin/pactl",&["list","short",list]);
            let mut names:Vec<_>=text.lines().map(|l|l.split_whitespace().nth(1).unwrap()).collect();
            names.sort_unstable();assert_eq!(names,expected);
        }
        let (tx,rx)=mpsc::sync_channel(64);
        let jobs=crate::control_queue::Queue::new();
        let watcher_jobs=jobs.clone();
        let _watcher=thread::spawn(move||watch(|kind,topology|{
            let _=watcher_jobs.external_audio_change(kind,topology);
            let _=tx.try_send((kind,topology));
        }));
        // Startup publishes both topology receipts once before and once
        // after the exact subscribe child starts. Require real connection
        // evidence as well: the listing command and watcher are distinct
        // pactl clients on this private Pulse server.
        for _ in 0..4 {assert!(rx.recv_timeout(Duration::from_secs(5)).unwrap().1);}
        let until=Instant::now()+Duration::from_secs(5);
        loop {
            let text=command("/usr/bin/pactl",&["list","short","clients"]);
            if text.lines().filter(|l|l.split_whitespace().last()==Some("pactl")).count()>=2 {break;}
            assert!(Instant::now()<until,"private subscribe client did not connect");
            thread::sleep(Duration::from_millis(50));
        }
        let read=|kind|audio_request(kind,AudioAction::Read).unwrap();
        let toggle=|kind|audio_request(kind,AudioAction::Toggle).unwrap();
        assert!(!read(Control::Volume).muted&&!read(Control::Microphone).muted);
        assert!(toggle(Control::Volume).muted);assert!(!read(Control::Microphone).muted);
        assert!(toggle(Control::Microphone).muted);assert!(read(Control::Volume).muted);
        assert!(!toggle(Control::Volume).muted);assert!(read(Control::Microphone).muted);
        assert!(!toggle(Control::Microphone).muted);
        for (action,value) in [(AudioAction::Set(200),200),(AudioAction::Set(0),0),
            (AudioAction::Relative(5),5),(AudioAction::Relative(-5),0)] {
            assert_eq!(audio_request(Control::Volume,action).unwrap().value,value);
            assert!(!read(Control::Microphone).muted);
        }
        println!("MYWM_PRIVATE_AUDIO_INDEPENDENT_BOUNDARIES_PASS");
        // Drain prior asynchronous changes until a bounded quiet interval,
        // so old toggles cannot impersonate a later external event.
        let drain=|| {
            let until=Instant::now()+Duration::from_secs(3);
            loop {
                match rx.recv_timeout(Duration::from_millis(150)) {
                    Ok(_)=>assert!(Instant::now()<until,"private event stream never settled"),
                    Err(mpsc::RecvTimeoutError::Timeout)=>return,
                    Err(e)=>panic!("private subscriber ended: {e}"),
                }
            }
        };
        let wait_event=|wanted| {
            let until=Instant::now()+Duration::from_secs(5);
            loop {
                let got=rx.recv_timeout(until.saturating_duration_since(Instant::now())).expect("actual private pactl event");
                if got==wanted {return;}
                assert!(Instant::now()<until,"actual private pactl event missing");
            }
        };
        drain();
        command("/usr/bin/pactl",&["set-sink-volume","mywm_test_sink_a","37%"]);
        wait_event((Control::Volume,false));
        assert_eq!(read(Control::Volume).value,37);
        assert!(!read(Control::Microphone).muted);
        drain();
        command("/usr/bin/pactl",&["set-source-mute","mywm_test_mic","1"]);
        wait_event((Control::Microphone,false));
        assert!(read(Control::Microphone).muted);assert_eq!(read(Control::Volume).value,37);
        println!("MYWM_PRIVATE_AUDIO_EXTERNAL_EVENTS_PASS");
        drain();
        let prior_epoch=jobs.audio_epoch(Control::Volume);
        command("/usr/bin/pactl",&["set-default-sink","mywm_test_sink_b"]);
        wait_event((Control::Volume,true));
        let until=Instant::now()+Duration::from_secs(5);
        // The Pulse daemon's server event can precede WirePlumber's
        // default propagation. Read only; never replay a write.
        loop {
            let text=command("/usr/bin/wpctl",&["inspect",sink]);
            if text.lines().any(|l|l.trim().trim_start_matches('*').trim()=="node.name = \"mywm_test_sink_b\""){break;}
            assert!(Instant::now()<until,"default sink did not propagate");thread::sleep(Duration::from_millis(50));
        }
        let b=default_identity(sink,"mywm_test_sink_b","Audio/Sink");
        assert!(b.0!=a.0&&b.1!=a.1&&b.0!=m.0&&b.1!=m.1);
        assert_eq!(default_identity(mic,"mywm_test_mic","Audio/Source"),m);
        assert_eq!(read(Control::Volume).value,21);assert!(read(Control::Microphone).muted);
        assert!(jobs.audio_epoch(Control::Volume)!=prior_epoch);
        println!("MYWM_PRIVATE_AUDIO_DEFAULT_EVENT_PASS");
        // The exact fixture process exits after this one ignored test;
        // production parent-death signal retires the subscribe child.
        println!("MYWM_PRIVATE_AUDIO_ACTUAL_PASS");
    }
}
