//! Native read-only PipeWire default and mixer observation. Control actions
//! and exact read receipts still use the existing WirePlumber worker.
use mywm::ui::Control;
use std::{ffi::c_void,time::{Duration,Instant}};

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
enum Event{Ready,Sink(bool),Source(bool),SinkUnavailable,SourceUnavailable}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub(crate) enum Observation{Changed,Topology,Unavailable}
fn event(value:u32)->Option<Event>{
    match value{0=>Some(Event::Ready),1=>Some(Event::Sink(true)),2=>Some(Event::Source(true)),
        3=>Some(Event::Sink(false)),4=>Some(Event::Source(false)),5=>Some(Event::SinkUnavailable),
        6=>Some(Event::SourceUnavailable),_=>None}
}
unsafe extern "C" {
    fn mywm_audio_observe(notify:unsafe extern "C" fn(*mut c_void,u32)->bool, userdata:*mut c_void)->i32;
}
fn observe(mut callback:impl FnMut(Event))->bool{
    unsafe extern "C" fn dispatch<F:FnMut(Event)>(data:*mut c_void,value:u32)->bool{
        let Some(event)=event(value)else{return false;};
        // FFI never unwinds into C. The callback belongs to this exact
        // blocking native loop and its storage outlives all removed hooks.
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(||unsafe{(&mut *data.cast::<F>())(event)})).is_ok()
    }
    fn run<F:FnMut(Event)>(callback:&mut F)->bool{
        unsafe{mywm_audio_observe(dispatch::<F>,(callback as *mut F).cast())==0}
    }
    run(&mut callback)
}
// One supervisor per compositor. It waits indefinitely (no timer, no
// polling or child) after the existing bounded observer reconnect burst.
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
    pub(crate) fn run(self,mut refresh:impl FnMut(Control,Observation)){
        loop{
            watch(&mut refresh);
            self.exhausted();
            // Sender belongs to the event-loop receipt handler. Its
            // destruction retires an idle supervisor; the native worker
            // owns no process that can survive compositor exit.
            if !self.wait(){return;}
        }
    }
}
#[derive(Default)]
struct ObservationGate { available:[bool;2] }
impl ObservationGate {
    fn event(&mut self,e:Event)->Option<(Control,Observation)>{
        let (kind,index,state)=match e{
            Event::Ready=>return None, // registry ACK, not endpoint availability
            Event::Sink(true)=>(Control::Volume,0,Observation::Topology),
            Event::Source(true)=>(Control::Microphone,1,Observation::Topology),
            Event::Sink(false)=>(Control::Volume,0,Observation::Changed),
            Event::Source(false)=>(Control::Microphone,1,Observation::Changed),
            Event::SinkUnavailable=>(Control::Volume,0,Observation::Unavailable),
            Event::SourceUnavailable=>(Control::Microphone,1,Observation::Unavailable),
        };
        match state{
            Observation::Topology=>self.available[index]=true,
            Observation::Unavailable if self.available[index]=>self.available[index]=false,
            // Initial/reconnect unknown is not loss of an observed identity.
            // Never invalidate an independent user read because of this.
            Observation::Unavailable=>return None,
            Observation::Changed if !self.available[index]=>return None,
            Observation::Changed=>(),
        }
        Some((kind,state))
    }
    fn loss(&mut self,mut refresh:impl FnMut(Control,Observation)){
        for event in [Event::SinkUnavailable,Event::SourceUnavailable]{
            if let Some((kind,state))=self.event(event){refresh(kind,state);}
        }
    }
}
pub(crate) fn watch(mut refresh:impl FnMut(Control,Observation)){
    let mut failures=0;
    loop{
        let started=Instant::now();
        let mut gate=ObservationGate::default();
        let ready=observe(|e|{if let Some((kind,state))=gate.event(e){refresh(kind,state);}});
        gate.loss(&mut refresh);
        if ready&&started.elapsed()>=Duration::from_secs(30){failures=0;}
        failures+=1;if failures>3{return;}
        // Bounded retry backoff only after failure, never a readiness guess.
        std::thread::sleep(Duration::from_secs(1u64<<(failures-1)));
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]
    fn initial_and_reconnect_unknown_never_retire_an_independent_explicit_receipt(){
        let q=crate::control_queue::Queue::new();
        assert!(q.submit(Control::Volume,0,String::new(),true));
        let explicit=q.recv(true);assert!(q.complete(explicit.kind,explicit.revision));
        let mut gate=ObservationGate::default();
        assert_eq!(gate.event(Event::Ready),None);
        assert_eq!(gate.event(Event::SinkUnavailable),None);
        assert_eq!(gate.event(Event::SourceUnavailable),None);
        gate.loss(|_,_|panic!("never-observed identity is not a loss"));
        assert!(q.admit_receipt(explicit.kind,explicit.revision,explicit.audio_epoch,true));
        assert_eq!(gate.event(Event::Sink(true)),Some((Control::Volume,Observation::Topology)));
        q.external_audio_change(Control::Volume,true);
        assert_eq!(gate.event(Event::SourceUnavailable),None);
        assert_eq!(gate.event(Event::SinkUnavailable),Some((Control::Volume,Observation::Unavailable)));
        q.audio_observation_unavailable(Control::Volume);
        assert!(!q.receipt_current(explicit.kind,explicit.revision,explicit.audio_epoch));
        assert_eq!(gate.event(Event::SinkUnavailable),None);
        gate.loss(|_,_|panic!("already-lost identity is not a second loss"));
        // A user subsequently requests a read while the observer is unavailable.
        assert!(q.submit(Control::Volume,0,String::new(),true));
        let second=q.recv(true);assert!(q.complete(second.kind,second.revision));
        let mut reconnect=ObservationGate::default();
        assert_eq!(reconnect.event(Event::Ready),None);
        assert_eq!(reconnect.event(Event::SinkUnavailable),None);
        reconnect.loss(|_,_|panic!("failed reconnect cannot clear user read"));
        assert!(q.admit_receipt(second.kind,second.revision,second.audio_epoch,true));
    }
    #[test]
    fn native_event_abi_keeps_ready_and_endpoints_distinct(){
        assert_eq!((0..8).map(event).collect::<Vec<_>>(),vec![Some(Event::Ready),Some(Event::Sink(true)),
            Some(Event::Source(true)),Some(Event::Sink(false)),Some(Event::Source(false)),
            Some(Event::SinkUnavailable),Some(Event::SourceUnavailable),None]);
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
        use std::{path::Path,process::Command,sync::mpsc,thread,time::Duration};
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
            ("sources",vec!["mywm_test_mic","mywm_test_mic_b","mywm_test_sink_a.monitor","mywm_test_sink_b.monitor"])] {
            let text=command("/usr/bin/pactl",&["list","short",list]);
            let mut names:Vec<_>=text.lines().map(|l|l.split_whitespace().nth(1).unwrap()).collect();
            names.sort_unstable();assert_eq!(names,expected);
        }
        let (tx,rx)=mpsc::sync_channel(64);
        let jobs=crate::control_queue::Queue::new();
        let watcher_jobs=jobs.clone();
        let _watcher=thread::spawn(move||{
            let mut gate=ObservationGate::default();
            observe(|e|{
                if let Some((kind,observation))=gate.event(e){
                    match observation{
                        Observation::Changed=>{let _=watcher_jobs.external_audio_change(kind,false);}
                        Observation::Topology=>{let _=watcher_jobs.external_audio_change(kind,true);}
                        Observation::Unavailable=>{let _=watcher_jobs.audio_observation_unavailable(kind);}
                    }
                }
                let _=tx.try_send(e);
            })
        });
        // The production native watcher emits Ready only after real server
        // registry+binding acknowledgements. No process-listing heuristic.
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(),Event::Ready);
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(),Event::Sink(true));
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(),Event::Source(true));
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
                    Err(e)=>panic!("private native observer ended: {e}"),
                }
            }
        };
        let wait_event=|wanted| {
            let until=Instant::now()+Duration::from_secs(5);
            loop {
                let got=rx.recv_timeout(until.saturating_duration_since(Instant::now())).expect("actual private native PipeWire event");
                if got==wanted {return;}
                assert!(Instant::now()<until,"actual private native PipeWire event missing");
            }
        };
        drain();
        command("/usr/bin/pactl",&["set-sink-volume","mywm_test_sink_a","37%"]);
        wait_event(Event::Sink(false));
        assert_eq!(read(Control::Volume).value,37);
        assert!(!read(Control::Microphone).muted);
        drain();
        command("/usr/bin/pactl",&["set-source-mute","mywm_test_mic","1"]);
        wait_event(Event::Source(false));
        assert!(read(Control::Microphone).muted);assert_eq!(read(Control::Volume).value,37);
        println!("MYWM_PRIVATE_AUDIO_EXTERNAL_EVENTS_PASS");
        drain();
        let prior_epoch=jobs.audio_epoch(Control::Volume);
        command("/usr/bin/pactl",&["set-default-sink","mywm_test_sink_b"]);
        wait_event(Event::Sink(true));
        let b=default_identity(sink,"mywm_test_sink_b","Audio/Sink");
        assert!(b.0!=a.0&&b.1!=a.1&&b.0!=m.0&&b.1!=m.1);
        assert_eq!(default_identity(mic,"mywm_test_mic","Audio/Source"),m);
        assert_eq!(read(Control::Volume).value,21);assert!(read(Control::Microphone).muted);
        assert!(jobs.audio_epoch(Control::Volume)!=prior_epoch);
        println!("MYWM_PRIVATE_AUDIO_DEFAULT_EVENT_PASS");
        drain();
        let prior_mic_epoch=jobs.audio_epoch(Control::Microphone);
        let prior_sink_epoch=jobs.audio_epoch(Control::Volume);
        command("/usr/bin/pactl",&["set-default-source","mywm_test_mic_b"]);
        wait_event(Event::Source(true));
        let n=default_identity(mic,"mywm_test_mic_b","Audio/Source");
        assert!(n.0!=m.0&&n.1!=m.1&&n.0!=b.0&&n.1!=b.1);
        assert_eq!(default_identity(sink,"mywm_test_sink_b","Audio/Sink"),b);
        assert!(!read(Control::Microphone).muted);assert_eq!(read(Control::Volume).value,21);
        assert!(jobs.audio_epoch(Control::Microphone)!=prior_mic_epoch);
        assert_eq!(jobs.audio_epoch(Control::Volume),prior_sink_epoch);
        println!("MYWM_PRIVATE_AUDIO_SOURCE_DEFAULT_EVENT_PASS");
        // The exact fixture process owns only a native observer thread;
        // no separate subscribe process can survive the fixture.
        println!("MYWM_PRIVATE_AUDIO_ACTUAL_PASS");
    }
}
