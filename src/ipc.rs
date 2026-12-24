use crate::{CalloopData, MyWm};
use serde_json::{json, Value};
use smithay::{
    backend::input::{ButtonState, InputEvent, KeyState},
    desktop::Window,
    reexports::{
        calloop::{generic::Generic, EventLoop, Interest, Mode, PostAction},
        wayland_protocols::xdg::shell::server::xdg_toplevel::State,
    },
    utils::SERIAL_COUNTER,
};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    path::PathBuf,
    time::Duration,
};

fn path(display: &str) -> io::Result<PathBuf> {
    if display.is_empty() || display.contains('/') {
        return Err(io::Error::other("invalid display"));
    }
    Ok(PathBuf::from(
        std::env::var_os("XDG_RUNTIME_DIR")
            .ok_or_else(|| io::Error::other("missing runtime directory"))?,
    )
    .join(format!("mywm-{display}.ctl")))
}

pub fn listen(ev: &EventLoop<CalloopData>, state: &MyWm) -> io::Result<()> {
    let path = path(&state.socket_name.to_string_lossy())?;
    if std::fs::symlink_metadata(&path).is_ok() {
        use std::os::unix::fs::FileTypeExt;
        if !std::fs::symlink_metadata(&path)?.file_type().is_socket()
            || UnixStream::connect(&path).is_ok()
        {
            return Err(io::Error::other("control socket already exists"));
        }
        std::fs::remove_file(&path)?;
    }
    let listener = UnixListener::bind(&path)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    listener.set_nonblocking(true)?;
    let (tx, rx) = std::sync::mpsc::sync_channel::<UnixStream>(8);
    let (requests, incoming) = smithay::reexports::calloop::channel::channel::<(
        Value,
        std::sync::mpsc::SyncSender<Value>,
    )>();
    let rx = std::sync::Arc::new(std::sync::Mutex::new(rx));
    for _ in 0..4 {
        let rx = rx.clone();
        let requests = requests.clone();
        std::thread::spawn(move || loop {
            let Ok(mut stream) = rx.lock().unwrap().recv() else {
                break;
            };
            let _ = stream.set_nonblocking(false);
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
            let mut line = String::new();
            let result = (|| -> Result<Value, Box<dyn std::error::Error>> {
                BufReader::new((&stream).take(65536)).read_line(&mut line)?;
                let request = serde_json::from_str(&line)?;
                let (reply, result) = std::sync::mpsc::sync_channel(1);
                requests
                    .send((request, reply))
                    .map_err(|_| "compositor stopped")?;
                Ok(result.recv_timeout(Duration::from_secs(25))?)
            })()
            .unwrap_or_else(|e| json!({"ok":false,"error":e.to_string()}));
            let _ = writeln!(stream, "{result}");
        });
    }
    ev.handle()
        .insert_source(
            Generic::new(listener, Interest::READ, Mode::Level),
            move |_, listener, _| {
                if let Ok((stream, _)) = listener.accept() {
                    let _ = tx.try_send(stream);
                }
                Ok(PostAction::Continue)
            },
        )
        .map_err(|e| io::Error::other(e.error))?;
    ev.handle()
        .insert_source(incoming, |event, _, data| {
            if let smithay::reexports::calloop::channel::Event::Msg((request, reply)) = event {
                if request["action"] == "subscribe" {
                    if data.state.locked || data.state.ipc_subscribers.len() >= 3 {
                        let _ =
                            reply.send(json!({"ok":false,"error":"locked or subscription limit"}));
                    } else {
                        data.state.ipc_subscribers.push((
                            std::time::Instant::now(),
                            request["since"].clone(),
                            reply,
                        ));
                        publish(&mut data.state);
                    }
                    return;
                }
                let result = dispatch(&mut data.state, &request);
                let _ = reply.send(match result {
                    Ok(value) => json!({"ok":true,"result":value}),
                    Err(error) => json!({"ok":false,"error":error}),
                });
            }
        })
        .map_err(|e| io::Error::other(e.error))?;
    Ok(())
}

pub fn request(request: &Value) -> Result<Value, Box<dyn std::error::Error>> {
    let mut stream = UnixStream::connect(path(&std::env::var("WAYLAND_DISPLAY")?)?)?;
    stream.set_read_timeout(Some(Duration::from_secs(27)))?;
    writeln!(stream, "{request}")?;
    let mut response = String::new();
    stream.take(1024 * 1024).read_to_string(&mut response)?;
    let value: Value = serde_json::from_str(&response)?;
    Ok(value)
}
pub fn cli(raw: &str) -> Result<(), Box<dyn std::error::Error>> {
    if matches!(raw, "--help" | "-h" | "help") {
        println!("{}", CLI_HELP);
        return Ok(());
    }
    let value = request(&serde_json::from_str(raw)?)?;
    println!("{}", serde_json::to_string_pretty(&value)?);
    if value["ok"] != true {
        return Err("control request failed".into());
    }
    Ok(())
}

fn number(v: &Value, key: &str) -> Result<u64, String> {
    v[key]
        .as_u64()
        .ok_or_else(|| format!("missing or invalid {key}"))
}
fn coordinate(v: &Value, key: &str) -> Result<i32, String> {
    v[key]
        .as_i64()
        .and_then(|n| i32::try_from(n).ok())
        .ok_or_else(|| format!("invalid {key}"))
}
fn boolean(v: &Value, key: &str) -> Result<bool, String> {
    v[key].as_bool().ok_or_else(|| format!("invalid {key}"))
}
fn window(s: &MyWm, v: &Value, key: &str) -> Result<Window, String> {
    let id = number(v, key)?;
    s.ipc_ids
        .iter()
        .find(|(w, n)| *n == id && s.window_order.contains(w))
        .map(|(w, _)| w.clone())
        .ok_or_else(|| "unknown window".into())
}
fn workspace(s: &MyWm, v: &Value) -> Result<usize, String> {
    let n = number(v, "workspace")?;
    if n >= s.workspaces.len() as u64 {
        Err("invalid workspace".into())
    } else {
        Ok(n as usize)
    }
}
pub fn dispatch(s: &mut MyWm, v: &Value) -> Result<Value, String> {
    let action = v["action"].as_str().ok_or("missing action")?;
    if action == "status" {
        return Ok(json!({"locked":s.locked,"workspace":s.active_workspace}));
    }
    if s.locked {
        return Err("session locked".into());
    }
    let serial = SERIAL_COUNTER.next_serial();
    let time = s.start_time.elapsed().as_micros() as u64;
    match action {
        "input_sequence" => {
            let events = v["events"].as_array().ok_or("missing events")?;
            if events.len() > 128 {
                return Err("too many events".into());
            }
            // Validate the whole batch before applying any input.
            for e in events {
                match e["action"].as_str() {
                    Some("key") => {
                        if !(1..=247).contains(&number(e, "code")?) {
                            return Err("invalid key".into());
                        }
                        boolean(e, "pressed")?;
                    }
                    Some("button") => {
                        if !(272..=279).contains(&number(e, "code")?) {
                            return Err("invalid button".into());
                        }
                        boolean(e, "pressed")?;
                    }
                    Some("pointer") => {
                        coordinate(e, "x")?;
                        coordinate(e, "y")?;
                    }
                    Some("scroll") => {
                        e["x"].as_f64().ok_or("invalid x")?;
                        e["y"].as_f64().ok_or("invalid y")?;
                    }
                    _ => return Err("invalid input action".into()),
                }
            }
            let mut keys = std::collections::BTreeSet::new();
            let mut buttons = std::collections::BTreeSet::new();
            for e in events {
                if s.locked {
                    break;
                }
                dispatch(s, e)?;
                let set = match e["action"].as_str() {
                    Some("key") => &mut keys,
                    Some("button") => &mut buttons,
                    _ => continue,
                };
                let code = number(e, "code")?;
                if boolean(e, "pressed")? {
                    set.insert(code);
                } else {
                    set.remove(&code);
                }
            }
            // Batches are self-contained: do not leave synthetic modifiers held.
            if !s.locked {
                for code in buttons {
                    dispatch(s, &json!({"action":"button","code":code,"pressed":false}))?;
                }
                for code in keys {
                    dispatch(s, &json!({"action":"key","code":code,"pressed":false}))?;
                }
            }
        }
        "settings" => return Ok(json!(s.input_config.rows())),
        "adjust_setting" => {
            let index = number(v, "index")? as usize;
            if index >= s.input_config.rows().len() {
                return Err("invalid setting".into());
            }
            let delta = coordinate(v, "delta")?;
            s.adjust_setting(index, delta);
        }
        "control" => {
            use mywm::ui::Control;
            let kind = match v["name"].as_str() {
                Some("volume") => Control::Volume,
                Some("brightness") => Control::Brightness,
                Some("contrast") => Control::Contrast,
                _ => return Err("invalid control".into()),
            };
            let value = number(v, "value")?;
            if value
                > if matches!(kind, Control::Volume) {
                    200
                } else {
                    100
                }
            {
                return Err("invalid control value".into());
            }
            let output = s.space.outputs().next().ok_or("no output")?.name();
            s.control_jobs.set(kind, output, value as u8);
        }
        "outputs" => {
            return Ok(json!(s.space.outputs().map(|o| {
            let rect=s.space.output_geometry(o).map(|r|[r.loc.x,r.loc.y,r.size.w,r.size.h]);
            json!({"name":o.name(),"rect":rect,"scale":o.current_scale().fractional_scale()})
        }).collect::<Vec<_>>()))
        }
        "pointer_position" => {
            let p = s.seat.get_pointer().unwrap().current_location();
            return Ok(json!({"x":p.x,"y":p.y}));
        }
        "windows" => {
            let focus = s.seat.get_keyboard().unwrap().current_focus();
            return Ok(json!(s.ipc_ids.iter().filter(|(w,_)|s.window_order.contains(w)).map(|(w,id)|{
                let rect=s.space.element_geometry(w).map(|r|[r.loc.x,r.loc.y,r.size.w,r.size.h]);
                let ws=s.workspaces.iter().position(|list|list.iter().any(|(x,_)|x==w)).or_else(||s.minimized.iter().find(|(x,_,_)|x==w).map(|(_,ws,_)|*ws)).unwrap_or(s.active_workspace);
                let parent=s.parent_window(w).and_then(|p|s.ipc_ids.iter().find_map(|(v,id)|(v==&p).then_some(*id)));
                json!({"id":id,"workspace":ws,"rect":rect,"floating":s.floating.contains(w),"group":s.groups.iter().position(|g|g.contains(w)),"parent":parent,"modal":s.is_modal_dialog(w),"focused":w.toplevel().is_some_and(|t|Some(t.wl_surface())==focus.as_ref())})
            }).collect::<Vec<_>>()));
        }
        "workspace" => {
            let ws = workspace(s, v)?;
            s.switch_workspace(ws);
        }
        "focus" => {
            let w = window(s, v, "id")?;
            s.activate_window(&w, serial);
        }
        "close" => {
            let w = window(s, v, "id")?;
            w.toplevel().unwrap().send_close();
        }
        "minimize" => {
            let w = window(s, v, "id")?;
            use smithay::wayland::shell::xdg::XdgShellHandler;
            s.minimize_request(w.toplevel().unwrap().clone());
        }
        "fullscreen" | "maximize" => {
            let w = window(s, v, "id")?;
            let on = boolean(v, "enabled")?;
            s.set_window_mode(
                w.toplevel().unwrap(),
                if action == "fullscreen" {
                    State::Fullscreen
                } else {
                    State::Maximized
                },
                on,
            );
        }
        "group" => {
            let w = window(s, v, "id")?;
            let on = boolean(v, "enabled")?;
            if on && s.is_transient(&w) {
                return Err("transient windows cannot join groups".into());
            }
            if s.groups.iter().any(|g| g.contains(&w)) != on {
                s.toggle_group(&w);
            }
        }
        "join" | "swap" => {
            let w = window(s, v, "id")?;
            let target = window(s, v, "target")?;
            if w == target
                || s.space.element_location(&w).is_none()
                || s.space.element_location(&target).is_none()
            {
                return Err("windows must be distinct and visible".into());
            }
            if s.is_transient(&w) || s.is_transient(&target) {
                return Err("transient windows cannot join or swap tiles".into());
            }
            if action == "join" {
                s.join(w, target);
            } else {
                s.swap_slots(&s.group_members(&w), &target);
            }
        }
        "move_workspace" => {
            let w = window(s, v, "id")?;
            let ws = workspace(s, v)?;
            s.ipc_move_workspace(&w, ws);
        }
        "geometry" => {
            let w = window(s, v, "id")?;
            let x = coordinate(v, "x")?;
            let y = coordinate(v, "y")?;
            let width = coordinate(v, "width")?;
            let height = coordinate(v, "height")?;
            if !(1..=16384).contains(&width)
                || !(1..=16384).contains(&height)
                || s.space.element_location(&w).is_none()
            {
                return Err("invalid geometry or hidden window".into());
            }
            s.float_group(&w, Some((width, height).into()), false);
            for m in s.group_members(&w) {
                s.space.map_element(m, (x, y), false);
            }
            s.retile();
        }
        "tile" => {
            let w = window(s, v, "id")?;
            if s.is_transient(&w) {
                return Err("transient windows remain floating while parented".into());
            }
            let members = s.group_members(&w);
            s.floating.retain(|m| !members.contains(m));
            s.retile();
        }
        "launch" => {
            let ws = workspace(s, v)?;
            let program = v["program"].as_str().ok_or("missing program")?;
            let args = v["args"]
                .as_array()
                .ok_or("missing args array")?
                .iter()
                .map(|a| a.as_str().ok_or("invalid arg"))
                .collect::<Result<Vec<_>, _>>()?;
            let mut cmd = mywm::launcher::client(program, &s.socket_name);
            cmd.args(args).env("MYWM_LAUNCH_WORKSPACE", ws.to_string());
            s.spawn_client(&mut cmd).map_err(|e| e.to_string())?;
        }
        "pointer" => {
            let x = coordinate(v, "x")? as f64;
            let y = coordinate(v, "y")? as f64;
            let pos = if s.selecting {
                s.selection_pointer
                    .unwrap_or_else(|| s.seat.get_pointer().unwrap().current_location())
            } else {
                s.seat.get_pointer().unwrap().current_location()
            };
            s.process_input_event::<crate::ipc_input::Remote>(InputEvent::PointerMotion {
                event: crate::ipc_input::Motion(time, x - pos.x, y - pos.y),
            });
        }
        "button" => {
            let code = number(v, "code")?;
            if !(272..=279).contains(&code) {
                return Err("invalid button".into());
            }
            let state = if boolean(v, "pressed")? {
                ButtonState::Pressed
            } else {
                ButtonState::Released
            };
            s.process_input_event::<crate::ipc_input::Remote>(InputEvent::PointerButton {
                event: crate::ipc_input::Button(time, code as u32, state),
            });
        }
        "key" => {
            let code = number(v, "code")?;
            if !(1..=247).contains(&code) {
                return Err("invalid evdev keycode".into());
            }
            let pressed = boolean(v, "pressed")?;
            let count = s.seat.get_keyboard().unwrap().pressed_keys().len() as u32;
            let state = if pressed {
                KeyState::Pressed
            } else {
                KeyState::Released
            };
            s.process_input_event::<crate::ipc_input::Remote>(InputEvent::Keyboard {
                event: crate::ipc_input::Key(
                    time,
                    code as u32,
                    state,
                    if pressed {
                        count + 1
                    } else {
                        count.saturating_sub(1)
                    },
                ),
            });
        }
        "scroll" => {
            let x = v["x"].as_f64().ok_or("invalid x")?;
            let y = v["y"].as_f64().ok_or("invalid y")?;
            s.process_input_event::<crate::ipc_input::Remote>(InputEvent::PointerAxis {
                event: crate::ipc_input::Scroll(time, x, y),
            });
        }
        "screenshot" => {
            if s.selecting
                || s.screenshot
                || s.pending_frame.is_some()
                || s.ipc_capture.is_some()
                || s.ipc_capture_inflight
            {
                return Err("capture busy".into());
            }
            let area = s
                .space
                .outputs()
                .next()
                .and_then(|o| s.space.output_geometry(o))
                .ok_or("no output")?;
            let id = s.ipc_capture_next;
            s.ipc_capture_next += 1;
            s.ipc_capture = Some(id);
            s.ipc_capture_inflight = true;
            s.ipc_capture_result = None;
            s.capture_region = Some((
                (0., 0.).into(),
                (area.size.w as f64, area.size.h as f64).into(),
            ));
            s.screenshot = true;
            return Ok(json!({"capture_id":id}));
        }
        "screenshot_result" => {
            let id = number(v, "capture_id")?;
            return match &s.ipc_capture_result {
                Some((n, Ok(path))) if *n == id => Ok(json!({"path":path})),
                Some((n, Err(e))) if *n == id => Err(e.clone()),
                _ if s.ipc_capture_inflight && id + 1 == s.ipc_capture_next => {
                    Ok(json!({"pending":true}))
                }
                _ => Err("unknown or expired capture".into()),
            };
        }
        "lock" => s.request_lock(),
        _ => return Err("unknown action".into()),
    }
    s.last_activity = std::time::Instant::now();
    Ok(Value::Null)
}
impl MyWm {
    pub(crate) fn ipc_move_workspace(&mut self, w: &Window, ws: usize) {
        let mut focused_popup = false;
        for member in self.workspace_members(w) {
            if let Some(entry) = self.minimized.iter_mut().find(|(v, _, _)| v == &member) {
                entry.1 = ws;
                continue;
            }
            let mut loc = self.space.element_location(&member);
            if loc.is_some() && ws != self.active_workspace {
                focused_popup |= self.dismiss_window_popup_grab(&member);
            }
            self.space.unmap_elem(&member);
            for list in &mut self.workspaces {
                if let Some(i) = list.iter().position(|(v, _)| v == &member) {
                    loc = Some(list.remove(i).1);
                }
            }
            if let Some(loc) = loc {
                if ws == self.active_workspace {
                    self.space.map_element(member, loc, false);
                } else {
                    self.workspaces[ws].push((member, loc));
                }
            }
        }
        self.retile();
        if focused_popup && !self.locked {
            let next = self.space.elements().next_back().cloned();
            let serial = SERIAL_COUNTER.next_serial();
            if let Some(next) = next {
                self.focus_client(&next, serial, true);
            } else {
                self.seat.get_keyboard().unwrap().set_focus(self, None, serial);
            }
        }
        self.refresh_hover_focus();
    }
}

pub fn publish(s: &mut MyWm) {
    if s.ipc_subscribers.is_empty() {
        return;
    }
    let snapshot = if s.locked {
        json!({"locked":true})
    } else {
        let focus = s.seat.get_keyboard().unwrap().current_focus();
        json!({"locked":false,"workspace":s.active_workspace,"windows":s.ipc_ids.iter().filter(|(w,_)|s.window_order.contains(w)).map(|(w,id)|json!({"id":id,"focused":w.toplevel().is_some_and(|t|Some(t.wl_surface())==focus.as_ref()),"rect":s.space.element_geometry(w).map(|r|[r.loc.x,r.loc.y,r.size.w,r.size.h]),"group":s.groups.iter().position(|g|g.contains(w))})).collect::<Vec<_>>()})
    };
    s.ipc_subscribers.retain(|(start, since, reply)| {
        let changed = *since != snapshot;
        if changed || start.elapsed() >= Duration::from_secs(20) {
            let _ = reply.try_send(json!({"ok":true,"result":snapshot,"changed":changed}));
            false
        } else {
            true
        }
    });
}

const CLI_HELP: &str = r#"Usage: mywm cli '<JSON request>' (ctl is an alias)
Set WAYLAND_DISPLAY and XDG_RUNTIME_DIR to the target session.
Actions and JSON fields:
  status, windows, outputs, pointer_position, settings, screenshot, lock
  workspace: workspace
  move_workspace: id, workspace
  launch: program, args (string array), workspace
  focus, close, minimize, tile: id
  fullscreen, maximize, group: id, enabled (boolean)
  join, swap: id, target
  geometry: id, x, y, width, height
  pointer, scroll: x, y
  key, button: code (Linux evdev), pressed (boolean)
  input_sequence: events (up to 128 input objects)
  adjust_setting: index, delta
  control: name (volume/brightness/contrast), value
  screenshot_result: capture_id
  subscribe: since (optional previous result)
Workspace indices are zero-based. Only status is allowed while locked.
Example: mywm cli '{"action":"windows"}'
"#;
