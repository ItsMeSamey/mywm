use mywm::ui::Control;
use std::{collections::VecDeque,sync::{Arc, Condvar, Mutex},time::{Duration,Instant}};
const AUDIO_QUEUE_LIMIT:usize=64;

#[derive(Clone)]
pub struct Queue(Arc<(Mutex<State>, Condvar)>);
struct State {
    pending: [Option<Job>; 2],
    audio: VecDeque<Job>,
    audio_overflow_reported:bool,
    in_flight: [Option<u64>; 4],
    // Explicit UI observation can coalesce into a currently running
    // observer read. Record that admission until the exact receipt retires.
    in_flight_audio_explicit:[bool;2],
    turn: usize,
    passive_audio_turn: usize,
    revisions: [u64; 4],
    audio_epochs:[u64;2],
    audio_refresh:[Option<Instant>;2],
    audio_topology_notice:[bool;2],
}
impl Default for State{
    fn default()->Self{
        Self{pending:Default::default(),audio:VecDeque::with_capacity(AUDIO_QUEUE_LIMIT),
            audio_overflow_reported:false,in_flight:Default::default(),in_flight_audio_explicit:[false;2],turn:0,passive_audio_turn:0,
            revisions:Default::default(),audio_epochs:[0;2],audio_refresh:[None;2],audio_topology_notice:[false;2]}
    }
}
impl State{
    fn enqueue_audio(&mut self,mut job:Job)->bool{
        // A mute is an ordered transition, not a level. Never coalesce
        // across it, even when two toggles have the same final state.
        // Independent microphone toggles are also ordered barriers.
        // Opposing relative changes at an unknown hardware level are
        // not inverses near the clamp: 198 +5 -5 is 195, not 198.
        // Only same-direction relative adjustments may combine. An
        // absolute target can still absorb the following relative delta
        // since its base is known; a later absolute target supersedes
        // earlier adjacent level changes.
        let replace=self.audio.back().is_some_and(|old|
            job.kind==Control::Volume&&old.kind==Control::Volume&&
            !job.is_mute()&&!old.is_mute()&&!job.read_only&&(
                old.read_only||job.target.is_some()||
                old.output==job.output&&(old.target.is_some()||
                    old.delta.signum()==job.delta.signum())));
        if !replace&&self.audio.len()>=AUDIO_QUEUE_LIMIT {
            if !self.audio_overflow_reported{
                self.audio_overflow_reported=true;
                eprintln!("audio control queue full; explicit request rejected, retry");
            }
            return false;
        }
        let i=index(job.kind);
        // A panel read can arrive after complete() but before calloop handles
        // the write receipt. Only another write may supersede that receipt.
        if !job.read_only { self.revisions[i]=self.revisions[i].wrapping_add(1); }
        job.revision=self.revisions[i];
        if replace{
            let old=self.audio.pop_back().unwrap();
            if job.target.is_none()&&job.delta!=0&&!old.read_only{
                if let Some(target)=old.target{
                    job.target=Some(i32::from(target).saturating_add(job.delta).clamp(0,200) as u8);
                    job.delta=0;
                }else{
                    job.delta=old.delta.saturating_add(job.delta).clamp(-200,200);
                    // Both are real relative changes of the same sign.
                    // There is no cancelled suffix that could obsolete a
                    // just-completed real receipt without a newer receipt.
                    debug_assert!(job.delta!=0);
                }
            }
        }
        self.audio.push_back(job);
        true
    }
}
#[derive(Clone)]
pub struct Job {
    pub kind: Control,
    pub delta: i32,
    pub target: Option<u8>,
    pub output: String,
    pub read_only: bool,
    pub revision: u64,
    pub audio_epoch:u64,
}
impl Job{
    fn is_mute(&self)->bool{
        matches!(self.kind,Control::Volume|Control::Microphone)&&!self.read_only&&self.target.is_none()&&self.delta==0
    }
}
fn index(kind: Control) -> usize {
    match kind {
        Control::Brightness => 0,
        Control::Contrast => 1,
        Control::Volume => 2,
        Control::Microphone => 3,
    }
}
impl Queue {
    pub fn new() -> Self {
        Self(Arc::new((Mutex::new(State::default()), Condvar::new())))
    }
    pub fn submit(&self, kind: Control, delta: i32, output: String, read_only: bool)->bool {
        self.enqueue(kind, delta, output, read_only, None)
    }
    pub fn set(&self, kind: Control, output: String, value: u8)->bool {
        self.enqueue(
            kind,
            0,
            output,
            false,
            Some(value.min(if kind == Control::Volume { 200 } else { 100 })),
        )
    }
    fn enqueue(
        &self,
        kind: Control,
        mut delta: i32,
        output: String,
        read_only: bool,
        target: Option<u8>,
    )->bool {
        let (lock, cv) = &*self.0;
        let mut state = lock.lock().unwrap();
        let i = index(kind);
        if matches!(kind,Control::Volume|Control::Microphone){
            if kind==Control::Microphone&&(delta!=0||target.is_some()){return false;}
            if read_only{
                if state.audio.iter().any(|job|job.kind==kind){return true;}
                if state.in_flight[i].is_some(){
                    state.in_flight_audio_explicit[i-2]=true;
                    return true;
                }
            }
            let accepted=state.enqueue_audio(Job{kind,delta,output,read_only,target,revision:0,audio_epoch:0});
            if accepted{cv.notify_all();}
            return accepted;
        }
        // A refresh is observational. It must neither supersede a write
        // waiting in the queue nor invalidate a write the worker has taken.
        if read_only && (state.pending[i].is_some() || state.in_flight[i].is_some()) {
            return true;
        }
        state.revisions[i] = state.revisions[i].wrapping_add(1);
        let revision = state.revisions[i];
        if let Some(old) = state.pending[i].take() {
            if delta != 0 && old.delta != 0 && old.output == output {
                delta = (old.delta + delta).clamp(-200, 200);
                if delta == 0 {
                    return true;
                }
            }
        }
        state.pending[i] = Some(Job {
            kind,
            delta,
            output,
            read_only,
            revision,
            target,
            audio_epoch:0,
        });
        cv.notify_all();
        true
    }
    // DDC shares one bus. Audio must not wait for monitor read retries.
    pub fn recv(&self, audio: bool) -> Job {
        let (lock, cv) = &*self.0;
        let mut state = lock.lock().unwrap();
        loop {
            if audio{
                if let Some(mut job)=state.audio.pop_front(){
                    let i=index(job.kind);
                    job.audio_epoch=state.audio_epochs[i-2];
                    state.in_flight[i]=Some(job.revision);
                    state.in_flight_audio_explicit[i-2]=true;
                    state.audio_overflow_reported=false;
                    return job;
                }
                // External events are observational and may arrive while a
                // write is in flight. Coalesce without dropping that dirty
                // receipt, behind accepted writes, at one bounded deadline
                // per endpoint. Passive reads never obsolete prior writes.
                let now=Instant::now();
                let mut next=None;
                // A busy sink can re-arm while its slow default-node read
                // runs. Alternate due passive endpoints so that repeated
                // speaker events cannot starve the microphone (or vice
                // versa). Explicit ordered requests still win above.
                let first=state.passive_audio_turn;
                for j in [first,1-first]{
                    if let Some(due)=state.audio_refresh[j]{
                        if due<=now{
                            state.audio_refresh[j]=None;
                            state.passive_audio_turn=1-j;
                            let i=j+2;let revision=state.revisions[i];
                            state.in_flight[i]=Some(revision);
                            state.in_flight_audio_explicit[j]=false;
                            return Job{kind:if j==0{Control::Volume}else{Control::Microphone},
                                delta:0,target:None,output:String::new(),read_only:true,revision,audio_epoch:state.audio_epochs[j]};
                        }
                        next=Some(next.map_or(due,|old:Instant|old.min(due)));
                    }
                }
                if let Some(due)=next{
                    state=cv.wait_timeout(state,due.saturating_duration_since(now)).unwrap().0;
                    continue;
                }
            }else{
                let first=state.turn;
                for i in [first,1-first]{
                    if let Some(job)=state.pending[i].take(){
                        state.in_flight[i]=Some(job.revision);
                        state.turn=1-i;
                        return job;
                    }
                }
            }
            state = cv.wait(state).unwrap();
        }
    }
    /// Return whether this exact audio completion was explicitly requested
    /// (including a coalesced panel read), not merely a subscription refresh.
    pub fn complete(&self, kind: Control, revision: u64)->bool {
        let mut state = self.0 .0.lock().unwrap();
        let i=index(kind);
        if state.in_flight[i] != Some(revision){return false;}
        state.in_flight[i]=None;
        i>=2&&std::mem::take(&mut state.in_flight_audio_explicit[i-2])
    }
    pub fn current(&self, kind: Control, revision: u64) -> bool {
        self.0 .0.lock().unwrap().revisions[index(kind)] == revision
    }
    pub fn external_audio_change(&self,kind:Control,topology:bool)->(u64,bool){
        assert!(matches!(kind,Control::Volume|Control::Microphone));
        let (lock,cv)=&*self.0;
        let mut state=lock.lock().unwrap();
        let j=index(kind)-2;
        if topology{state.audio_epochs[j]=state.audio_epochs[j].wrapping_add(1);}
        // At most one queued UI notice per endpoint. Consume reads the
        // latest epoch under this same lock; an event after consume will
        // re-arm, and an event before consume is included in its receipt.
        let notify_topology=topology&&!state.audio_topology_notice[j];
        if notify_topology{state.audio_topology_notice[j]=true;}
        let new=state.audio_refresh[j].is_none();
        if new{state.audio_refresh[j]=Some(Instant::now()+Duration::from_millis(75));}
        let epoch=state.audio_epochs[j];if new{cv.notify_all();}(epoch,notify_topology)
    }
    pub fn take_audio_topology(&self,kind:Control)->Option<u64>{
        let mut state=self.0.0.lock().unwrap();let j=index(kind)-2;
        std::mem::take(&mut state.audio_topology_notice[j]).then_some(state.audio_epochs[j])
    }
    pub fn audio_epoch(&self,kind:Control)->u64{
        self.0.0.lock().unwrap().audio_epochs[index(kind)-2]
    }
    // Rendering may run before the queued topology notice reaches calloop.
    // Never display the previous source's mute receipt after the observer
    // has advanced its epoch. Rendering must not wait on the audio worker.
    pub(crate) fn confirmed_audio_value<T>(&self,kind:Control,receipt_epoch:u64,value:Option<T>)->Option<T>{
        let state=self.0.0.try_lock().ok()?;
        if state.audio_epochs[index(kind)-2]==receipt_epoch{value}else{None}
    }
    pub fn receipt_current(&self,kind:Control,revision:u64,audio_epoch:u64)->bool{
        let state=self.0.0.lock().unwrap();let i=index(kind);
        state.revisions[i]==revision&&(i<2||state.audio_epochs[i-2]==audio_epoch)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn observer_reads_do_not_rearm_but_explicit_coalesced_receipts_do(){
        let q=Queue::new();
        // Admit pending observer reads deterministically without sleeping.
        let observer=|kind|{
            let i=index(kind)-2;
            q.0.0.lock().unwrap().audio_refresh[i]=Some(Instant::now());
            q.recv(true)
        };
        let passive=observer(Control::Volume);
        assert!(passive.read_only);
        assert!(!q.complete(passive.kind,passive.revision));
        let mic=observer(Control::Microphone);
        assert!(q.submit(Control::Volume,0,String::new(),true));
        assert!(q.submit(Control::Microphone,0,String::new(),true));
        // Coalescing an explicit mic read marks only that in-flight
        // receipt; the explicit queued speaker receipt remains independent.
        assert!(q.complete(mic.kind,mic.revision));
        let volume=q.recv(true);
        assert!(volume.read_only&&volume.kind==Control::Volume);
        assert!(!q.complete(volume.kind,volume.revision.wrapping_add(1)));
        assert!(q.complete(volume.kind,volume.revision));
        assert!(!q.complete(volume.kind,volume.revision));
        let passive_again=observer(Control::Microphone);
        assert!(!q.complete(passive_again.kind,passive_again.revision));
        assert!(q.submit(Control::Volume,5,String::new(),false));
        let hotkey=q.recv(true);
        assert!(q.complete(hotkey.kind,hotkey.revision));
    }

    #[test]
    fn coalesces_and_rejects_stale() {
        let q = Queue::new();
        q.submit(Control::Brightness, 1, "DP-1".into(), false);
        let old = 1;
        q.submit(Control::Brightness, 1, "DP-1".into(), false);
        assert!(!q.current(Control::Brightness, old));
        let job = q.recv(false);
        assert_eq!(job.delta, 2);
        assert!(q.current(Control::Brightness, job.revision));
    }
    #[test]
    fn opposing_adjustments_do_not_turn_into_mute() {
        let q = Queue::new();
        q.submit(Control::Volume, 20, "DP-1".into(), false);
        q.submit(Control::Volume, -20, "DP-1".into(), false);
        assert_eq!(q.0 .0.lock().unwrap().audio.len(),2);
        let plus=q.recv(true);
        assert_eq!(plus.delta,20);
        assert!(!plus.is_mute());
        q.complete(plus.kind,plus.revision);
        let minus=q.recv(true);
        assert_eq!(minus.delta,-20);
        assert!(!minus.is_mute());
    }
    #[test]
    fn explicit_audio_mute_is_not_replaced_by_later_volume_target() {
        let q = Queue::new();
        // The hardware mute key and slider can be dispatched during the
        // same compositor tick, before the audio worker obtains either.
        // A volume setting must not erase the explicitly requested mute
        // transition without changing the separate microphone.
        q.submit(Control::Volume, 0, String::new(), false);
        q.set(Control::Volume, String::new(), 53);
        let first = q.recv(true);
        assert_eq!(first.kind, Control::Volume);
        assert!(!first.read_only);
        assert_eq!(first.delta, 0);
        assert_eq!(first.target, None, "pending mute replaced by volume write");
        q.complete(first.kind,first.revision);
        assert!(!q.0 .0.lock().unwrap().audio.is_empty());
        assert_eq!(q.recv(true).target,Some(53));
    }
    #[test]
    fn external_audio_epochs_coalesce_behind_writes_and_reject_stale_receipts(){
        let q=Queue::new();
        assert!(q.submit(Control::Volume,0,String::new(),false));
        let write=q.recv(true);
        let old=write.audio_epoch;
        assert_eq!(q.external_audio_change(Control::Volume,false),(old,false));
        let (first,wake)=q.external_audio_change(Control::Volume,true);
        assert!(wake);assert_ne!(old,first);
        let mut newer=first;
        for _ in 0..10_000{
            let (epoch,wake)=q.external_audio_change(Control::Volume,true);
            assert!(!wake);newer=epoch;
        }
        assert_eq!(q.external_audio_change(Control::Volume,false),(newer,false));
        let (mic_epoch,wake)=q.external_audio_change(Control::Microphone,true);assert!(wake);
        assert_eq!(q.take_audio_topology(Control::Volume),Some(newer));
        assert_eq!(q.take_audio_topology(Control::Volume),None);
        // Event after consume must re-arm once, not disappear.
        let (newer,wake)=q.external_audio_change(Control::Volume,true);assert!(wake);
        assert_eq!(q.take_audio_topology(Control::Volume),Some(newer));
        assert_eq!(q.take_audio_topology(Control::Microphone),Some(mic_epoch));
        assert_eq!(q.take_audio_topology(Control::Microphone),None);
        assert!(!q.receipt_current(write.kind,write.revision,old));
        q.complete(write.kind,write.revision);
        {
            let mut state=q.0.0.lock().unwrap();assert!(state.audio_refresh.iter().all(Option::is_some));
            state.audio_refresh=[Some(Instant::now()),Some(Instant::now())];
        }
        let sink=q.recv(true);
        assert_eq!((sink.kind,sink.audio_epoch,sink.revision),(Control::Volume,newer,write.revision));
        assert!(sink.read_only&&q.receipt_current(sink.kind,sink.revision,sink.audio_epoch));
        q.complete(sink.kind,sink.revision);
        let mic=q.recv(true);assert_eq!((mic.kind,mic.audio_epoch),(Control::Microphone,mic_epoch));
        assert!(mic.read_only);q.complete(mic.kind,mic.revision);
        assert!(q.0.0.lock().unwrap().audio_refresh.iter().all(Option::is_none));
    }
    #[test]
    fn panel_read_preserves_completed_writes_until_a_new_write_or_route(){
        for kind in [Control::Volume,Control::Microphone] {
            let q=Queue::new();
            assert!(q.submit(kind,0,String::new(),false));
            let write=q.recv(true);
            assert!(q.complete(kind,write.revision));
            assert!(q.submit(kind,0,String::new(),true));
            assert!(q.receipt_current(kind,write.revision,write.audio_epoch));
            assert!(q.recv(true).read_only);
            assert!(q.submit(kind,0,String::new(),false));
            assert!(!q.receipt_current(kind,write.revision,write.audio_epoch));
        }
    }
    #[test]
    fn speaker_switch_masks_level_and_mute_without_masking_mic(){
        let q=Queue::new();
        let speaker=Control::Volume;
        let live=Some((Some(false),Some(100u8)));
        assert_eq!(q.confirmed_audio_value(speaker,0,live),live);
        let (epoch,_)=q.external_audio_change(speaker,true);
        assert_eq!(q.confirmed_audio_value(speaker,0,live),None);
        assert_eq!(q.confirmed_audio_value(speaker,0,Some(100u8)),None);
        assert_eq!(q.confirmed_audio_value(Control::Microphone,0,Some(true)),Some(true));
        assert_eq!(q.confirmed_audio_value(speaker,epoch,live),live);
    }
    #[test]
    fn default_microphone_switch_hides_old_mute_before_topology_notice(){
        let q=Queue::new();
        let a=q.audio_epoch(Control::Microphone);
        // A confirmed muted microphone is displayed until a new route is
        // observed. B is live, but its receipt has not arrived yet.
        assert_eq!(q.confirmed_audio_value(Control::Microphone,a,Some(true)),Some(true));
        let (b,notify)=q.external_audio_change(Control::Microphone,true);
        assert!(notify&&a!=b);
        // No event-loop topology consumption yet: both panel and OSD
        // queries must resolve to unknown, not stale A-muted.
        assert_eq!(q.confirmed_audio_value(Control::Microphone,a,Some(true)),None);
        assert_eq!(q.confirmed_audio_value(Control::Microphone,a,Some(1u8)),None);
        assert_eq!(q.take_audio_topology(Control::Microphone),Some(b));
        assert_eq!(q.confirmed_audio_value(Control::Microphone,b,Some(false)),Some(false));
        assert_eq!(q.confirmed_audio_value(Control::Microphone,b,Some(0u8)),Some(0));
        assert_eq!(q.confirmed_audio_value(Control::Microphone,b,None::<bool>),None);
        // A renderer never blocks on an unrelated queue owner.
        let _guard=q.0.0.lock().unwrap();
        assert_eq!(q.confirmed_audio_value(Control::Microphone,b,Some(false)),None);
    }
    #[test]
    fn due_passive_audio_endpoints_cannot_starve_each_other(){
        let q=Queue::new();
        let due=|kind|{
            q.external_audio_change(kind,true);
            q.0.0.lock().unwrap().audio_refresh[index(kind)-2]=Some(Instant::now());
        };
        due(Control::Volume);due(Control::Microphone);
        let sink=q.recv(true);
        assert!(sink.read_only&&sink.kind==Control::Volume);
        // A slow sink observation's next topology arrives while it is
        // running; the original microphone refresh is still overdue.
        due(Control::Volume);
        assert!(!q.receipt_current(sink.kind,sink.revision,sink.audio_epoch));
        assert!(!q.complete(sink.kind,sink.revision));
        // Accepted explicit control requests remain ahead of observation.
        assert!(q.submit(Control::Volume,0,String::new(),false));
        let toggle=q.recv(true);
        assert!(toggle.is_mute()&&toggle.kind==Control::Volume);
        assert!(q.complete(toggle.kind,toggle.revision));
        let mic=q.recv(true);
        assert!(mic.read_only&&mic.kind==Control::Microphone);
        assert!(q.receipt_current(mic.kind,mic.revision,mic.audio_epoch));
        // The mirror case must service a due sink before repeated mic.
        due(Control::Microphone);
        assert!(!q.receipt_current(mic.kind,mic.revision,mic.audio_epoch));
        assert!(!q.complete(mic.kind,mic.revision));
        let sink=q.recv(true);
        assert!(sink.read_only&&sink.kind==Control::Volume);
        assert!(q.receipt_current(sink.kind,sink.revision,sink.audio_epoch));
        assert!(!q.complete(sink.kind,sink.revision));
        let mic=q.recv(true);
        assert!(mic.read_only&&mic.kind==Control::Microphone);
        assert!(q.receipt_current(mic.kind,mic.revision,mic.audio_epoch));
        assert!(!q.complete(mic.kind,mic.revision));
        assert!(q.0.0.lock().unwrap().audio_refresh.iter().all(Option::is_none));
    }
    #[test]
    fn independent_mic_toggles_preserve_order_and_receipt_authority(){
        let q=Queue::new();
        assert!(q.submit(Control::Volume,0,String::new(),false));
        assert!(q.submit(Control::Microphone,0,String::new(),false));
        assert!(q.set(Control::Volume,String::new(),65));
        assert!(q.submit(Control::Microphone,0,String::new(),false));
        assert!(q.submit(Control::Microphone,0,String::new(),true));
        assert!(!q.set(Control::Microphone,String::new(),100));
        let speaker=q.recv(true);assert_eq!(speaker.kind,Control::Volume);assert!(speaker.is_mute());
        q.complete(speaker.kind,speaker.revision);
        let mic=q.recv(true);assert_eq!(mic.kind,Control::Microphone);assert!(mic.is_mute());
        assert!(!q.current(mic.kind,mic.revision));
        q.complete(mic.kind,mic.revision);
        let level=q.recv(true);assert_eq!(level.target,Some(65));assert!(q.current(level.kind,level.revision));
        q.complete(level.kind,level.revision);
        let mic2=q.recv(true);assert_eq!(mic2.kind,Control::Microphone);assert!(q.current(mic2.kind,mic2.revision));
        q.complete(mic2.kind,mic2.revision);
        assert!(q.submit(Control::Volume,0,String::new(),true));
        assert!(q.submit(Control::Microphone,0,String::new(),true));
        let speaker=q.recv(true);assert!(speaker.read_only&&speaker.kind==Control::Volume);
        q.complete(speaker.kind,speaker.revision);
        let mic=q.recv(true);assert!(mic.read_only&&mic.kind==Control::Microphone);
        assert!(q.current(mic.kind,mic.revision));
    }
    #[test]
    fn audio_mute_barriers_preserve_double_toggle_and_coalesce_only_adjacent_levels(){
        let q=Queue::new();
        assert!(q.set(Control::Volume,String::new(),30));
        assert!(q.set(Control::Volume,String::new(),40));
        assert!(q.submit(Control::Volume,0,String::new(),false));
        assert!(q.submit(Control::Volume,0,String::new(),false));
        assert!(q.set(Control::Volume,String::new(),50));
        assert!(q.submit(Control::Volume,5,String::new(),false));
        assert!(q.submit(Control::Volume,0,String::new(),true));
        assert_eq!(q.0 .0.lock().unwrap().audio.len(),4);
        let first=q.recv(true);
        assert_eq!(first.target,Some(40));
        q.complete(first.kind,first.revision);
        let first_mute=q.recv(true);
        assert!(first_mute.is_mute());
        q.complete(first_mute.kind,first_mute.revision);
        let second_mute=q.recv(true);
        assert!(second_mute.is_mute());
        assert_ne!(first_mute.revision,second_mute.revision);
        q.complete(second_mute.kind,second_mute.revision);
        assert_eq!(q.recv(true).target,Some(55));
    }
    #[test]
    fn completed_receipt_before_opposing_relative_jobs_gets_new_effective_receipts(){
        let q=Queue::new();
        q.submit(Control::Volume,0,String::new(),false);
        let mute=q.recv(true);
        // The audio worker completed its backend request, but main-loop
        // event delivery has not happened yet. A queued +/- pair must not
        // disappear and leave this receipt stale with no replacement.
        q.complete(mute.kind,mute.revision);
        q.submit(Control::Volume,5,String::new(),false);
        q.submit(Control::Volume,-5,String::new(),false);
        assert!(!q.current(mute.kind,mute.revision));
        assert_eq!(q.0 .0.lock().unwrap().audio.len(),2);
        let mut value=198i32;
        for (i,delta) in [5,-5].into_iter().enumerate(){
            let job=q.recv(true);
            assert_eq!(job.delta,delta);
            assert!(!job.is_mute()&&job.target.is_none());
            value=(value+job.delta).clamp(0,200);
            q.complete(job.kind,job.revision);
            assert_eq!(q.current(job.kind,job.revision),i==1);
        }
        assert_eq!(value,195);
        assert!(q.0 .0.lock().unwrap().audio.is_empty());
    }
    #[test]
    fn same_direction_relative_and_known_absolute_clamped_targets_coalesce(){
        let q=Queue::new();
        q.submit(Control::Volume,5,String::new(),false);
        q.submit(Control::Volume,5,String::new(),false);
        assert_eq!(q.0 .0.lock().unwrap().audio.len(),1);
        let plus=q.recv(true);
        assert_eq!(plus.delta,10);
        q.complete(plus.kind,plus.revision);
        q.set(Control::Volume,String::new(),198);
        q.submit(Control::Volume,5,String::new(),false);
        q.submit(Control::Volume,-5,String::new(),false);
        assert_eq!(q.0 .0.lock().unwrap().audio.len(),1);
        assert_eq!(q.recv(true).target,Some(195));
    }
    #[test]
    fn mirrored_lower_clamp_preserves_unknown_relative_order_and_known_targets(){
        let q=Queue::new();
        q.submit(Control::Volume,-5,String::new(),false);
        q.submit(Control::Volume,5,String::new(),false);
        assert_eq!(q.0 .0.lock().unwrap().audio.len(),2);
        let mut value=2i32;
        for delta in [-5,5]{
            let job=q.recv(true);
            assert_eq!(job.delta,delta);
            assert!(!job.is_mute()&&job.target.is_none());
            value=(value+job.delta).clamp(0,200);
            q.complete(job.kind,job.revision);
        }
        assert_eq!(value,5);
        q.set(Control::Volume,String::new(),2);
        q.submit(Control::Volume,-5,String::new(),false);
        q.submit(Control::Volume,5,String::new(),false);
        assert_eq!(q.0 .0.lock().unwrap().audio.len(),1);
        assert_eq!(q.recv(true).target,Some(5));
    }
    #[test]
    fn pathological_audio_saturation_rejects_explicitly_without_losing_accepted_mutes(){
        let q=Queue::new();
        for _ in 0..AUDIO_QUEUE_LIMIT{assert!(q.submit(Control::Volume,0,String::new(),false));}
        let before=q.0 .0.lock().unwrap().revisions[2];
        assert!(!q.submit(Control::Volume,0,String::new(),false));
        assert!(!q.set(Control::Volume,String::new(),53));
        assert_eq!(q.0 .0.lock().unwrap().revisions[2],before);
        for _ in 0..AUDIO_QUEUE_LIMIT{
            let job=q.recv(true);
            assert!(job.is_mute());
            q.complete(job.kind,job.revision);
        }
        assert!(q.0 .0.lock().unwrap().audio.is_empty());
        assert!(q.submit(Control::Volume,0,String::new(),false));
        assert!(q.recv(true).is_mute());
    }
    #[test]
    fn passive_refresh_cannot_supersede_a_dispatched_write() {
        let q = Queue::new();
        q.set(Control::Brightness, "DP-1".into(), 73);
        let active = q.recv(false);
        assert_eq!(active.target, Some(73));
        // The worker has taken the job but hasn't entered the DDC call.
        q.submit(Control::Brightness, 0, "DP-1".into(), true);
        assert!(q.current(active.kind, active.revision));
        assert!(q.0 .0.lock().unwrap().pending[0].is_none());
        // Other controls still proceed independently.
        q.submit(Control::Contrast, 0, "DP-1".into(), true);
        assert_eq!(q.recv(false).kind, Control::Contrast);
        q.complete(active.kind, active.revision);
        q.submit(Control::Brightness, 0, "DP-1".into(), true);
        let refresh = q.recv(false);
        assert!(refresh.read_only);
        q.submit(Control::Brightness, 0, "DP-1".into(), true);
        assert!(q.current(refresh.kind, refresh.revision));
        assert!(q.0 .0.lock().unwrap().pending[0].is_none());
    }
    #[test]
    fn explicit_write_still_supersedes_passive_reads_and_stale_completion() {
        let q = Queue::new();
        q.submit(Control::Volume, 0, String::new(), true);
        let refresh = q.recv(true);
        q.set(Control::Volume, String::new(), 53);
        assert!(!q.current(refresh.kind, refresh.revision));
        q.complete(refresh.kind, refresh.revision);
        let write = q.recv(true);
        assert_eq!(write.target, Some(53));
        q.complete(refresh.kind, refresh.revision); // late duplicate receipt
        q.submit(Control::Volume, 0, String::new(), true);
        assert!(q.current(write.kind, write.revision));
        assert!(q.0 .0.lock().unwrap().audio.is_empty());
        q.complete(write.kind, write.revision);
        q.submit(Control::Volume, 0, String::new(), true);
        assert!(q.recv(true).read_only);
    }
    #[test]
    fn burst_retains_final_target() {
        let q = Queue::new();
        q.set(Control::Brightness, "DP-1".into(), 50);
        let old = q.recv(false);
        for i in 0..10000 {
            q.set(Control::Brightness, "DP-1".into(), (i % 101) as u8);
        }
        q.set(Control::Brightness, "DP-1".into(), 0);
        q.submit(Control::Brightness, 0, "DP-1".into(), true);
        q.set(Control::Volume, String::new(), 200);
        q.set(Control::Contrast, "DP-1".into(), 65);
        assert!(!q.current(old.kind, old.revision));
        assert_eq!(q.recv(true).target, Some(200));
        assert_eq!(q.recv(false).target, Some(65));
        assert_eq!(q.recv(false).target, Some(0));
        let state=q.0 .0.lock().unwrap();
        assert!(state.pending.iter().all(Option::is_none)&&state.audio.is_empty());
    }
}
