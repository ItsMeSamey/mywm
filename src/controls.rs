use crate::ui::Control;
use std::{io, process::Command};
fn run(program: &str, args: &[&str]) -> io::Result<String> {
    // wpctl receipts have a strict machine grammar; inherit all other
    // environment settings but keep the child locale independent of the UI.
    let output = Command::new(program).args(args).env("LC_ALL", "C").output()?;
    if !output.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&output.stderr).into_owned(),
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}
// Unknown until an exact current endpoint receipt is accepted.
static MUTED:std::sync::atomic::AtomicU8=std::sync::atomic::AtomicU8::new(0);
static MIC_MUTED:std::sync::atomic::AtomicU8=std::sync::atomic::AtomicU8::new(0);
fn cached_mute(cell:&std::sync::atomic::AtomicU8)->Option<bool>{
    match cell.load(std::sync::atomic::Ordering::Relaxed){1=>Some(false),2=>Some(true),_=>None}
}
pub fn muted()->bool{speaker_muted()==Some(true)}
pub fn speaker_muted()->Option<bool>{cached_mute(&MUTED)}
pub fn mic_muted()->Option<bool>{cached_mute(&MIC_MUTED)}
pub fn publish_audio_mute(kind:Control,value:Option<bool>){
    let cell=match kind{Control::Volume=>&MUTED,Control::Microphone=>&MIC_MUTED,_=>return};
    cell.store(match value{Some(false)=>1,Some(true)=>2,None=>0},std::sync::atomic::Ordering::Relaxed);
}
#[cfg(test)]
fn volume(s:&str)->io::Result<u8>{mute_receipt(s).map(|(level,_)|level)}
fn read_number(path: &std::path::Path) -> io::Result<u64> {
    std::fs::read_to_string(path)?
        .trim()
        .parse()
        .map_err(io::Error::other)
}
fn backlight(dir: &std::path::Path, delta: i8, target: Option<u8>) -> io::Result<u8> {
    let max = read_number(&dir.join("max_brightness"))?;
    if max == 0 {
        return Err(io::Error::other("zero maximum brightness"));
    }
    let current = read_number(&dir.join("brightness"))?;
    if delta == 0 && target.is_none() {
        return Ok((current * 100 / max).min(100) as u8);
    }
    let step = (max * delta.unsigned_abs() as u64).div_ceil(100);
    let next = if let Some(v) = target {
        ((max * v as u64 + 50) / 100).max(1)
    } else if delta >= 0 {
        current.saturating_add(step).min(max)
    } else {
        current.saturating_sub(step).max(1)
    };
    match std::fs::write(dir.join("brightness"), next.to_string()) {
        Ok(()) => {}
        Err(e)
            if e.kind() == io::ErrorKind::PermissionDenied
                && dir.starts_with("/sys/class/backlight") =>
        {
            logind_brightness(dir, next)?
        }
        Err(e) => return Err(e),
    }
    Ok((read_number(&dir.join("brightness"))? * 100 / max).min(100) as u8)
}
fn logind_brightness(dir: &std::path::Path, value: u64) -> io::Result<()> {
    let name = dir
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| io::Error::other("invalid backlight name"))?;
    let value = u32::try_from(value).map_err(io::Error::other)?;
    let bus = zbus::blocking::Connection::system().map_err(io::Error::other)?;
    bus.call_method(
        Some("org.freedesktop.login1"),
        "/org/freedesktop/login1/session/auto",
        Some("org.freedesktop.login1.Session"),
        "SetBrightness",
        &("backlight", name, value),
    )
    .map_err(io::Error::other)?;
    Ok(())
}
fn adjust_backlight(delta: i8, target: Option<u8>) -> io::Result<u8> {
    let root = std::path::Path::new("/sys/class/backlight");
    let mut devices = std::fs::read_dir(root)?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .collect::<Vec<_>>();
    devices.sort_by_key(|p| p.file_name().is_none_or(|n| n != "intel_backlight"));
    backlight(
        &devices
            .into_iter()
            .next()
            .ok_or_else(|| io::Error::other("no backlight"))?,
        delta,
        target,
    )
}
pub fn adjust(kind:Control,delta:i8)->io::Result<u8>{
    match kind{
        Control::Volume=>legacy_audio(kind,AudioAction::Relative(i32::from(delta))),
        Control::Brightness=>adjust_backlight(delta,None),
        Control::Contrast=>Err(io::Error::new(io::ErrorKind::Unsupported,"contrast requires native output color control")),
        Control::Microphone=>Err(io::Error::other("microphone has no level adjustment")),
    }
}
pub fn set_value(kind:Control,v:u8)->io::Result<u8>{
    match kind{
        Control::Brightness=>adjust_backlight(0,Some(v.min(100))),
        Control::Volume=>legacy_audio(kind,AudioAction::Set(v)),
        Control::Contrast=>Err(io::Error::other("DDC required")),
        Control::Microphone=>Err(io::Error::other("microphone has no level target")),
    }
}
pub fn current_volume()->io::Result<u8>{legacy_audio(Control::Volume,AudioAction::Read)}
pub fn mute()->io::Result<u8>{legacy_audio(Control::Volume,AudioAction::Toggle)}
pub fn current_mic_mute()->io::Result<u8>{legacy_audio(Control::Microphone,AudioAction::Read)}
pub fn toggle_mic_mute()->io::Result<u8>{legacy_audio(Control::Microphone,AudioAction::Toggle)}
// Require the complete wpctl receipt before updating either mute state
// or level. Output and input are independent, never linked.
// An external default sink change between wpctl calls is not atomic;
// this observes the default sink at the post-toggle confirmation point.
fn mute_receipt(status:&str)->io::Result<(u8,bool)>{
    let bad=||io::Error::other("invalid audio mute receipt");
    let mut fields=status.split_whitespace();
    if fields.next()!=Some("Volume:"){return Err(bad());}
    let value: f64=fields.next().ok_or_else(bad)?.parse().map_err(|_|bad())?;
    if !value.is_finite()||value<0.0{return Err(bad());}
    let muted=match fields.next(){
        None=>false,
        Some("[MUTED]")=>true,
        _=>return Err(bad()),
    };
    if fields.next().is_some(){return Err(bad());}
    Ok(((value*100.).round().clamp(0.,200.) as u8,muted))
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum AudioAction{Read,Toggle,Set(u8),Relative(i32)}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct AudioReceipt{pub value:u8,pub muted:bool}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
struct Endpoint{id:u32,serial:u64}
fn endpoint(text:&str)->io::Result<Endpoint>{
    let bad=||io::Error::other("default audio endpoint identity unavailable");
    let mut lines=text.lines();
    let first=lines.next().ok_or_else(bad)?.trim();
    let id=first.strip_prefix("id ").and_then(|v|v.strip_suffix(", type PipeWire:Interface:Node"))
        .and_then(|v|v.parse::<u32>().ok()).filter(|v|*v!=0).ok_or_else(bad)?;
    let mut serial=None;
    for line in lines{
        let line=line.trim().trim_start_matches('*').trim();
        if let Some(value)=line.strip_prefix("object.serial = "){
            if serial.is_some(){return Err(bad());}
            let numeric=value.strip_prefix('"').and_then(|v|v.strip_suffix('"')).unwrap_or(value);
            serial=Some(numeric.parse::<u64>().ok().filter(|v|*v!=0).ok_or_else(bad)?);
        }
    }
    Ok(Endpoint{id,serial:serial.ok_or_else(bad)?})
}
fn audio_with(kind:Control,action:AudioAction,mut audio:impl FnMut(&[&str])->io::Result<String>)->io::Result<AudioReceipt>{
    let default=match kind{Control::Volume=>"@DEFAULT_AUDIO_SINK@",Control::Microphone=>"@DEFAULT_AUDIO_SOURCE@",
        _=>return Err(io::Error::other("not an audio control"))};
    if kind==Control::Microphone&&matches!(action,AudioAction::Set(_)|AudioAction::Relative(_)){
        return Err(io::Error::other("microphone has no level target"));
    }
    let before=endpoint(&audio(&["inspect",default])?)?;
    // Keep the symbolic default for every operation: WirePlumber resolves
    // the sink/source of the intended class when each command runs. Never
    // target an old numeric ID that might have disappeared and been reused.
    match action{
        AudioAction::Read=>(),
        AudioAction::Toggle=>{audio(&["set-mute",default,"toggle"])?;},
        AudioAction::Set(value)=>{audio(&["set-volume","-l","2.0",default,&format!("{}%",value.min(200))])?;},
        AudioAction::Relative(delta)=>{
            let delta=delta.clamp(-200,200);
            let arg=format!("{}%{}",delta.unsigned_abs(),if delta>=0{"+"}else{"-"});
            audio(&["set-volume","-l","2.0",default,&arg])?;
        }
    }
    let (level,muted)=mute_receipt(&audio(&["get-volume",default])?)?;
    // Pre/post numeric id + object.serial and the caller's topology epoch
    // reject observed default changes. Separate wpctl commands are NOT
    // an atomic transaction (an unobserved A->B->A remains possible).
    // Never replay a mutation or claim a receipt after a detected change.
    if endpoint(&audio(&["inspect",default])?)?!=before{
        return Err(io::Error::other("default audio endpoint changed"));
    }
    Ok(AudioReceipt{value:if kind==Control::Microphone{u8::from(muted)}else{level},muted})
}
pub fn audio_request(kind:Control,action:AudioAction)->io::Result<AudioReceipt>{
    // Each child is bounded even if the audio daemon disappears mid-call.
    // timeout only owns this exact direct wpctl command; no retry of a write.
    audio_with(kind,action,|args|{
        let mut command=vec!["--kill-after=1s","3s","/usr/bin/wpctl"];
        command.extend_from_slice(args);
        run("/usr/bin/timeout",&command)
    })
}
fn legacy_audio(kind:Control,action:AudioAction)->io::Result<u8>{
    let receipt=audio_request(kind,action);
    publish_audio_mute(kind,receipt.as_ref().ok().map(|r|r.muted));
    receipt.map(|r|r.value)
}
#[cfg(test)]
mod tests {
    use super::*;
    fn node(id:u32,serial:u64)->String{format!("id {id}, type PipeWire:Interface:Node\n    * object.serial = \"{serial}\"\n")}
    #[test]
    fn speaker_and_microphone_mute_are_independent(){
        for initial_mic in [false,true]{
            let mut sink=false;let mut source=initial_mic;let mut calls=vec![];
            let mut fake=|args:&[&str]|->io::Result<String>{
                calls.push(args.iter().map(|s|s.to_string()).collect::<Vec<_>>());
                match args{
                    ["inspect","@DEFAULT_AUDIO_SINK@"]=>return Ok(node(11,101)),
                    ["inspect","@DEFAULT_AUDIO_SOURCE@"]=>return Ok(node(22,202)),
                    ["set-mute","@DEFAULT_AUDIO_SINK@","toggle"]=>sink=!sink,
                    ["set-mute","@DEFAULT_AUDIO_SOURCE@","toggle"]=>source=!source,
                    ["get-volume","@DEFAULT_AUDIO_SINK@"]=>return Ok(if sink{"Volume: 0.42 [MUTED]"}else{"Volume: 0.42"}.into()),
                    ["get-volume","@DEFAULT_AUDIO_SOURCE@"]=>return Ok(if source{"Volume: 0.67 [MUTED]"}else{"Volume: 0.67"}.into()),
                    _=>panic!("unexpected audio operation {args:?}"),
                }
                Ok(String::new())
            };
            assert_eq!(audio_with(Control::Volume,AudioAction::Toggle,&mut fake).unwrap(),AudioReceipt{value:42,muted:true});
            assert_eq!(audio_with(Control::Microphone,AudioAction::Read,&mut fake).unwrap().muted,initial_mic);
            assert_eq!(audio_with(Control::Microphone,AudioAction::Toggle,&mut fake).unwrap().muted,!initial_mic);
            assert_eq!(audio_with(Control::Volume,AudioAction::Toggle,&mut fake).unwrap(),AudioReceipt{value:42,muted:false});
            drop(fake);assert!(!sink);assert_eq!(source,!initial_mic);
            let mutations:Vec<_>=calls.iter().filter(|a|a[0]=="set-mute").cloned().collect();
            assert_eq!(mutations,vec![vec!["set-mute","@DEFAULT_AUDIO_SINK@","toggle"],vec!["set-mute","@DEFAULT_AUDIO_SOURCE@","toggle"],vec!["set-mute","@DEFAULT_AUDIO_SINK@","toggle"]]);
        }
    }
    #[test]
    fn input_and_output_failures_do_not_guess_or_cross_targets(){
        for status in ["malformed [MUTED]","garbage 0.52 [MUTED]","Volume: NaN [MUTED]",
            "Volume: inf [MUTED]","Volume: -0.52 [MUTED]","Volume: invalid [MUTED]",
            "Volume: 0.52 [MUTED] extra","Volume: 0.52 extra [MUTED]","Volume: 0.52 [MUTED] [MUTED]"]{
            for kind in [Control::Volume,Control::Microphone]{
                let default=if kind==Control::Volume{"@DEFAULT_AUDIO_SINK@"}else{"@DEFAULT_AUDIO_SOURCE@"};
                assert!(audio_with(kind,AudioAction::Toggle,|args|match args{
                    ["inspect",target] if *target==default=>Ok(node(11,101)),
                    ["set-mute",target,"toggle"] if *target==default=>Ok(String::new()),
                    ["get-volume",target] if *target==default=>Ok(status.into()),
                    _=>panic!("unexpected audio operation {args:?}"),
                }).is_err());
            }
        }
        for fail_at in [1,2,3,4]{
            let mut count=0;
            assert!(audio_with(Control::Microphone,AudioAction::Toggle,|args|{
                count+=1;if count==fail_at{return Err(io::Error::other("no input"));}
                match args{["inspect","@DEFAULT_AUDIO_SOURCE@"]=>Ok(node(22,202)),
                    ["set-mute","@DEFAULT_AUDIO_SOURCE@","toggle"]=>Ok(String::new()),["get-volume","@DEFAULT_AUDIO_SOURCE@"]=>Ok("Volume: 0.5".into()),
                    _=>panic!("unexpected mic operation {args:?}")}
            }).is_err());assert_eq!(count,fail_at);
        }
    }
    #[test]
    fn default_microphone_read_rejects_a_to_b_then_accepts_live_b(){
        let mut reads=0;
        let changed=audio_with(Control::Microphone,AudioAction::Read,|args|match args{
            ["inspect","@DEFAULT_AUDIO_SOURCE@"]=>{reads+=1;Ok(if reads==1{node(11,101)}else{node(12,202)})},
            ["get-volume","@DEFAULT_AUDIO_SOURCE@"]=>Ok("Volume: 0.5 [MUTED]".into()),
            _=>panic!("unexpected mic operation {args:?}"),
        });
        assert!(changed.is_err());assert_eq!(reads,2);
        let live=audio_with(Control::Microphone,AudioAction::Read,|args|match args{
            ["inspect","@DEFAULT_AUDIO_SOURCE@"]=>Ok(node(12,202)),
            ["get-volume","@DEFAULT_AUDIO_SOURCE@"]=>Ok("Volume: 0.5".into()),
            _=>panic!("unexpected mic operation {args:?}"),
        }).unwrap();
        assert_eq!(live,AudioReceipt{value:0,muted:false});
    }
    #[test]
    fn audio_endpoint_replacement_rejects_old_receipt_without_replay(){
        let mut inspections=0;let mut writes=0;
        let result=audio_with(Control::Volume,AudioAction::Set(0),|args|match args{
            ["inspect","@DEFAULT_AUDIO_SINK@"]=>{inspections+=1;Ok(node(11,if inspections==1{101}else{303}))},
            ["set-volume","-l","2.0","@DEFAULT_AUDIO_SINK@","0%"]=>{writes+=1;Ok(String::new())},
            ["get-volume","@DEFAULT_AUDIO_SINK@"]=>Ok("Volume: 0.0".into()),
            _=>panic!("unexpected operation {args:?}"),
        });
        assert!(result.is_err());assert_eq!((inspections,writes),(2,1));
        let mut writes=0;
        let accepted=audio_with(Control::Volume,AudioAction::Set(200),|args|match args{
            ["inspect","@DEFAULT_AUDIO_SINK@"]=>Ok(node(12,304)),
            ["set-volume","-l","2.0","@DEFAULT_AUDIO_SINK@","200%"]=>{writes+=1;Ok(String::new())},
            ["get-volume","@DEFAULT_AUDIO_SINK@"]=>Ok("Volume: 2.0 [MUTED]".into()),
            _=>panic!("unexpected operation {args:?}"),
        }).unwrap();
        assert_eq!(writes,1);assert_eq!(accepted,AudioReceipt{value:200,muted:true});
        assert!(endpoint("id 11, type PipeWire:Interface:Node").is_err());
    }
    #[test]
    fn exact_mute_receipt_preserves_valid_output_level(){
        assert_eq!(mute_receipt("Volume: 0.00 [MUTED]\n").unwrap(),(0,true));
        assert_eq!(mute_receipt("Volume: 1.75\n").unwrap(),(175,false));
        assert_eq!(mute_receipt("Volume: 2.00 [MUTED]").unwrap(),(200,true));
        assert_eq!(mute_receipt("Volume: 3.00").unwrap(),(200,false));
    }
    #[test]
    fn parses_actual_values() {
        assert_eq!(volume("Volume: 0.42").unwrap(), 42);
        assert_eq!(volume("Volume: 1.75").unwrap(), 175);
        assert_eq!(volume("Volume: 0.42 [MUTED]").unwrap(), 42);
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("max_brightness"), "2000").unwrap();
        std::fs::write(dir.path().join("brightness"), "500").unwrap();
        assert_eq!(backlight(dir.path(), 5, None).unwrap(), 30);
        assert_eq!(backlight(dir.path(), -10, None).unwrap(), 20);
        assert_eq!(backlight(dir.path(), -100, None).unwrap(), 0);
        assert_eq!(read_number(&dir.path().join("brightness")).unwrap(), 1);
    }
}
