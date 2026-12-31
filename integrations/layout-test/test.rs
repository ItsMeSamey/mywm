#[test]
#[ignore]
fn protocol_layout_acceptance() {
    use smithay::{
        input::pointer::MotionEvent,
        output::{Mode, Output, PhysicalProperties, Subpixel},
        utils::{Transform, SERIAL_COUNTER},
    };
    use std::{
        process::{Child, Command},
        time::{Duration, Instant},
    };
    struct Clients(Vec<Child>);
    impl Drop for Clients {
        fn drop(&mut self) {
            for c in &mut self.0 {
                let _ = c.kill();
                let _ = c.wait();
            }
        }
    }
    let mut clients = Clients(vec![]);
    let mut ev = EventLoop::try_new().unwrap();
    let display = Display::new().unwrap();
    let display_handle = display.handle();
    let mut data = CalloopData {
        state: MyWm::new(&mut ev, display),
        display_handle,
    };
    let output = Output::new(
        "fixture".into(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "test".into(),
            model: "test".into(),
        },
    );
    output.change_current_state(
        Some(Mode {
            size: (1920, 1080).into(),
            refresh: 60000,
        }),
        Some(Transform::Normal),
        None,
        Some((0, 0).into()),
    );
    data.state.space.map_output(&output, (0, 0));
    // A clamped adjustment needs no confirmation. A pending scale change
    // must not save the old scale or leave focus on a vanished row.
    {
        use mywm::ui::DISPLAY_CONFIRM_ROW;
        let state = &mut data.state;
        state.adjust_display(1, -1);
        assert!(state.display_rollback.is_none());
        state.adjust_display(1, 1);
        assert_eq!(state.display_scale_request, Some(1.25));
        state.settings_menu = Some(DISPLAY_CONFIRM_ROW);
        assert_eq!(state.settings_rows().len(), DISPLAY_CONFIRM_ROW + 1);
        state.adjust_display(2, 1);
        assert!(state.display_rollback.is_some());
        state.display_rollback.as_mut().unwrap().2 = Instant::now();
        state.check_display_timeout();
        assert_eq!(state.settings_rows().len(), DISPLAY_CONFIRM_ROW);
        assert_eq!(state.settings_menu, Some(DISPLAY_CONFIRM_ROW - 1));
        assert_eq!(state.display_scale_request.take(), Some(1.));
        assert_eq!(state.display_request.take(), output.current_mode());
        state.settings_menu = None;
    }
    let pump = |ev: &mut EventLoop<CalloopData>, data: &mut CalloopData| {
        ev.dispatch(Duration::from_millis(10), data).unwrap();
        data.display_handle.flush_clients().unwrap();
    };
    let wait = |ev: &mut EventLoop<CalloopData>, data: &mut CalloopData, n: usize| {
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            pump(ev, data);
            if data.state.space.elements().count() == n
                && data
                    .state
                    .space
                    .elements()
                    .all(|w| !w.geometry().size.is_empty())
            {
                break;
            }
            assert!(Instant::now() < end, "waiting for {n} clients");
        }
        for _ in 0..20 {
            pump(ev, data);
        }
    };
    let motion = |data: &mut CalloopData, x: f64, y: f64| {
        let pos = (x, y).into();
        let p = data.state.seat.get_pointer().unwrap();
        let under = data.state.surface_under(pos);
        data.state.focus_hovered_window(pos);
        p.motion(
            &mut data.state,
            under,
            &MotionEvent {
                location: pos,
                serial: SERIAL_COUNTER.next_serial(),
                time: 0,
            },
        );
        p.frame(&mut data.state);
    };
    let spawn = |data: &CalloopData, clients: &mut Clients| {
        clients.0.push(
            Command::new(
                std::env::var_os("MYWM_TEST_CLIENT").expect("run integrations/layout-test/run.sh"),
            )
            .env("WAYLAND_DISPLAY", &data.state.socket_name)
            .spawn()
            .unwrap(),
        );
    };
    let focused = |data: &CalloopData, w: &smithay::desktop::Window| {
        assert_eq!(
            data.state
                .seat
                .get_keyboard()
                .unwrap()
                .current_focus()
                .as_ref(),
            Some(w.toplevel().unwrap().wl_surface())
        )
    };
    motion(&mut data, 1500., 500.);
    spawn(&data, &mut clients);
    wait(&mut ev, &mut data, 1);
    let first = data.state.window_order[0].clone();
    motion(&mut data, 100., 500.);
    spawn(&data, &mut clients);
    wait(&mut ev, &mut data, 2);
    let left = data.state.window_order[0].clone();
    assert_ne!(left, first);
    assert_eq!(data.state.space.element_geometry(&left).unwrap().loc.x, 0);
    assert_eq!(
        data.state.space.element_geometry(&first).unwrap().loc.x,
        960
    );
    focused(&data, &left);
    motion(&mut data, 1500., 500.);
    focused(&data, &first);
    motion(&mut data, 100., 500.);
    focused(&data, &left);
    data.state.toggle_group(&left);
    assert_eq!(data.state.groups, vec![vec![left.clone()]]);
    spawn(&data, &mut clients);
    wait(&mut ev, &mut data, 3);
    let tab = data.state.groups[0]
        .iter()
        .find(|w| *w != &left)
        .unwrap()
        .clone();
    assert_eq!(
        data.state.space.element_geometry(&tab),
        data.state.space.element_geometry(&left)
    );
    assert_eq!(
        data.state.space.element_geometry(&first).unwrap().loc.x,
        960
    );
    focused(&data, &tab);
    motion(&mut data, 1500., 500.);
    spawn(&data, &mut clients);
    wait(&mut ev, &mut data, 4);
    assert_eq!(data.state.groups[0].len(), 2);
    let right = data
        .state
        .window_order
        .iter()
        .find(|w| *w != &first && !data.state.groups[0].contains(w))
        .unwrap()
        .clone();
    assert!(data
        .state
        .space
        .element_geometry(&right)
        .unwrap()
        .contains((1500, 500)));
    focused(&data, &right);
    clients.0[2].kill().unwrap();
    clients.0[2].wait().unwrap();
    wait(&mut ev, &mut data, 3);
    assert_eq!(data.state.groups, vec![vec![left.clone()]]);
    motion(&mut data, 100., 500.);
    spawn(&data, &mut clients);
    wait(&mut ev, &mut data, 4);
    assert_eq!(data.state.groups[0].len(), 2);
    let new_tab = data.state.groups[0]
        .iter()
        .find(|w| *w != &left)
        .unwrap()
        .clone();
    data.state.toggle_group(&new_tab);
    assert_eq!(data.state.groups, vec![vec![left.clone()]]);
    data.state.toggle_group(&left);
    assert!(data.state.groups.is_empty());
    let id = data
        .state
        .ipc_ids
        .iter()
        .find(|(w, _)| w == &left)
        .unwrap()
        .1;
    let call = |data: &mut CalloopData, request: serde_json::Value| {
        crate::ipc::dispatch(&mut data.state, &request).unwrap()
    };
    call(
        &mut data,
        serde_json::json!({"action":"move_workspace","id":id,"workspace":2}),
    );
    assert!(data.state.space.element_location(&left).is_none());
    assert!(data.state.workspaces[2].iter().any(|(w, _)| w == &left));
    call(&mut data, serde_json::json!({"action":"focus","id":id}));
    assert_eq!(data.state.active_workspace, 2);
    focused(&data, &left);
    call(
        &mut data,
        serde_json::json!({"action":"launch","program":std::env::var("MYWM_TEST_CLIENT").unwrap(),"args":[],"workspace":3}),
    );
    let end = Instant::now() + Duration::from_secs(5);
    while data.state.workspaces[3].is_empty() {
        pump(&mut ev, &mut data);
        assert!(Instant::now() < end);
    }
    assert_eq!(data.state.active_workspace, 2);
    let launched = data.state.workspaces[3][0].0.clone();
    call(
        &mut data,
        serde_json::json!({"action":"workspace","workspace":3}),
    );
    wait(&mut ev, &mut data, 1);
    assert!(!launched.geometry().size.is_empty());
    // Exercise the real socket and the same input handler as physical devices.
    crate::ipc::listen(&ev, &data.state).unwrap();
    let socket = std::path::PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap()).join(
        format!("mywm-{}.ctl", data.state.socket_name.to_string_lossy()),
    );
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        let mut stream = std::os::unix::net::UnixStream::connect(socket).unwrap();
        writeln!(stream, "{{\"action\":\"windows\"}}").unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        tx.send(serde_json::from_str::<serde_json::Value>(&response).unwrap())
            .unwrap();
    });
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        pump(&mut ev, &mut data);
        if let Ok(reply) = rx.try_recv() {
            assert_eq!(reply["ok"], true);
            assert!(reply["result"].is_array());
            break;
        }
        assert!(Instant::now() < end);
    }
    call(
        &mut data,
        serde_json::json!({"action":"pointer","x":100,"y":500}),
    );
    focused(&data, &launched);
    for (code, pressed) in [(125, true), (34, true), (34, false), (125, false)] {
        call(
            &mut data,
            serde_json::json!({"action":"key","code":code,"pressed":pressed}),
        );
    }
    assert!(data
        .state
        .groups
        .iter()
        .any(|g| g == &vec![launched.clone()]));
    call(
        &mut data,
        serde_json::json!({"action":"pointer","x":100,"y":200}),
    );
    assert_eq!(
        data.state.seat.get_pointer().unwrap().current_location(),
        (100., 200.).into()
    );
    let launched_id = data
        .state
        .ipc_ids
        .iter()
        .find(|(w, _)| w == &launched)
        .unwrap()
        .1;
    call(
        &mut data,
        serde_json::json!({"action":"group","id":launched_id,"enabled":false}),
    );
    call(
        &mut data,
        serde_json::json!({"action":"geometry","id":launched_id,"x":50,"y":50,"width":400,"height":300}),
    );
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        pump(&mut ev, &mut data);
        let r = data.state.space.element_geometry(&launched).unwrap();
        if r.loc == (50, 50).into() && r.size == (400, 300).into() {
            break;
        }
        assert!(Instant::now() < end, "actual geometry: {:?}", r);
    }
    for accept in [false, true] {
        data.state.menu = Some((String::new(), 0));
        data.state.selecting = true;
        data.state.frozen = Some((
            vec![0; 4].into(),
            1,
            1,
            smithay::backend::renderer::element::memory::MemoryRenderBuffer::from_slice(
                &[0; 4],
                smithay::backend::allocator::Fourcc::Abgr8888,
                (1, 1),
                1,
                smithay::utils::Transform::Normal,
                None,
            ),
        ));
        data.state.selection_start = Some((100., 100.).into());
        data.state.selection_end = Some((500., 400.).into());
        let g = data
            .state
            .space
            .outputs()
            .next()
            .and_then(|o| data.state.space.output_geometry(o))
            .unwrap();
        let (x, y) = mywm::ui::capture_label_origin(100, 100, 500, 400, g.size.w, g.size.h);
        data.state.selection_pointer =
            Some(((x + if accept { 22 } else { 298 }) as f64, (y + 20) as f64).into());
        for state in [
            smithay::backend::input::ButtonState::Pressed,
            smithay::backend::input::ButtonState::Released,
        ] {
            data.state.process_input_event::<crate::ipc_input::Remote>(
                smithay::backend::input::InputEvent::PointerButton {
                    event: crate::ipc_input::Button(0, 272, state, 0),
                },
            );
        }
        assert!(!data.state.selecting);
        assert_eq!(data.state.screenshot, accept);
        assert_eq!(data.state.frozen.is_some(), accept);
        assert!(data.state.menu.is_some());
        data.state.screenshot = false;
        data.state.frozen = None;
    }
    data.state.menu = None;
    data.state.input_config.idle_screen_off_seconds = 2;
    data.state.input_config.idle_lock_seconds = 4;
    data.state.last_activity = Instant::now() - Duration::from_secs(3);
    data.state.check_idle();
    assert!(data.state.screen_off_due());
    assert!(!data.state.locked);
    data.state.last_activity = Instant::now() - Duration::from_secs(5);
    data.state.check_idle();
    assert!(data.state.locked);
    assert!(data.state.screen_off_due());
    data.state.locked = false;
    data.state.internal_lock = false;
    data.state.input_config.idle_screen_off_seconds = 4;
    data.state.input_config.idle_lock_seconds = 2;
    data.state.last_activity = Instant::now() - Duration::from_secs(3);
    data.state.check_idle();
    assert!(data.state.locked);
    assert!(!data.state.screen_off_due());
    data.state.last_activity = Instant::now() - Duration::from_secs(5);
    assert!(data.state.screen_off_due());
    data.state.process_input_event::<crate::ipc_input::Remote>(
        smithay::backend::input::InputEvent::PointerMotion {
            event: crate::ipc_input::Motion(0, 1., 1.),
        },
    );
    assert!(!data.state.screen_off_due());
    assert!(data.state.locked);
    data.state.locked = true;
    assert!(crate::ipc::dispatch(
        &mut data.state,
        &serde_json::json!({"action":"key","code":30,"pressed":true})
    )
    .is_err());
    data.state.locked = false;
    for (_, child, _) in &mut data.state.children {
        let _ = child.kill();
        let _ = child.wait();
    }
}
