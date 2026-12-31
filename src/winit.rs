use std::{cell::Cell, rc::Rc, time::{Duration, Instant}};

use smithay::{
    backend::{
        renderer::{damage::OutputDamageTracker, gles::GlesRenderer, ImportDma},
        winit::{self, WinitEvent},
    },
    output::{Mode, Output, PhysicalProperties, Scale, Subpixel},
    reexports::calloop::EventLoop,
    utils::{Rectangle, Transform},
};

use crate::{CalloopData, MyWm};
smithay::backend::renderer::element::render_elements! {
 NestedDesktopElement<=GlesRenderer>;
 Overlay=crate::drag::Overlay,
 Space=smithay::desktop::space::SpaceRenderElements<GlesRenderer,smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement<GlesRenderer>>,
}

fn animation_active(now: Instant, scroll: Option<Instant>, stopwatch: bool) -> bool {
    stopwatch || scroll.is_some_and(|at| now.saturating_duration_since(at) < Duration::from_millis(140))
}

#[test]
fn nested_history_animation_has_a_bounded_lifetime() {
    let start = Instant::now();
    assert!(!animation_active(start, None, false));
    assert!(animation_active(start + Duration::from_millis(139), Some(start), false));
    assert!(!animation_active(start + Duration::from_millis(140), Some(start), false));
    assert!(animation_active(start, None, true));
}

fn needs_animation(state: &MyWm) -> bool {
    state.share.live_active() || state.screenshot || state.full_shots != 0
        || state.pending_frame.is_some() || state.ipc_capture_inflight
        || crate::render::capture_flash_wake(state) || state.held_control.is_some()
        || state.drag.is_some() || state.dnd.is_some() || state.selecting
        || animation_active(Instant::now(), state.history_motion.map(|(_, at)| at),
            state.timer_menu == Some(3) && state.clock_app.started.is_some())
        || crate::cursor::deadline().is_some()
}

fn awaiting_frame(state: &MyWm, windows: &[smithay::desktop::Window]) -> bool {
    use smithay::wayland::compositor::{SurfaceAttributes, SurfaceData};
    let pending = |states: &SurfaceData| {
        !states.cached_state.get::<SurfaceAttributes>().current().frame_callbacks.is_empty()
    };
    let mut found = false;
    if let Some(cursor) = crate::cursor::client_surface(state) {
        smithay::desktop::utils::with_surfaces_surface_tree(cursor, |_, states| found |= pending(states));
    }
    found || windows.iter().any(|window| {
        window.with_surfaces(|_, states| found |= pending(states));
        found
    })
}

pub fn init_winit(
    event_loop: &mut EventLoop<CalloopData>,
    data: &mut CalloopData,
) -> Result<(), Box<dyn std::error::Error>> {
    let display_handle = &mut data.display_handle;
    let state = &mut data.state;

    #[cfg(debug_assertions)]
    let mut drag_frame_probe=crate::debug_drag_frame::Probe::admit_if_requested()?;
    use smithay::reexports::winit::{dpi::LogicalSize, window::Window};
    let (mut backend, winit) = winit::init_from_attributes::<GlesRenderer>(
        Window::default_attributes()
            .with_inner_size(LogicalSize::new(1280.0, 800.0))
            .with_title("MyWm")
            .with_visible(true),
    )?;
    backend.window().set_cursor_visible(false);

    let formats = backend.renderer().dmabuf_formats();
    if formats.iter().next().is_some() {
        if state.isolation_enabled(){state.domain_capabilities.dmabuf_formats=formats.iter().copied().collect();}
        state
            .initial_protocols_mut().dmabuf_state
            .create_global::<MyWm>(display_handle, formats.iter().copied());
        eprintln!(
            "DMA-BUF: {} supported format/modifier pairs",
            formats.iter().count()
        );
    }
    let mode = Mode {
        size: backend.window_size(),
        refresh: 60_000,
    };

    let output = Output::new(
        "winit".to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "Smithay".into(),
            model: "Winit".into(),
        },
    );
    if !state.isolation_enabled(){output.create_global::<MyWm>(display_handle);}
    output.change_current_state(
        Some(mode),
        Some(Transform::Flipped180),
        Some(Scale::Fractional(backend.scale_factor())),
        Some((0, 0).into()),
    );
    output.set_preferred(mode);
    if state.isolation_enabled(){state.domain_outputs.advertise(crate::session_domain::DomainId::INITIAL,&output,display_handle);}

    state.space.map_output(&output, (0, 0));

    let font = mywm::ui::font();
    let mut damage_tracker = OutputDamageTracker::from_output(&output);
    let mut hidden_imports = crate::hidden_imports::HiddenImports::default();

    std::env::set_var("WAYLAND_DISPLAY", &state.socket_name);

    // Draw after dispatch so commits and input from the same batch are included.
    let redraw = Rc::new(Cell::new(false));
    let ready = redraw.clone();
    let render_output = output.clone();
    event_loop
        .handle()
        .insert_source(winit, move |event, _, data| {
            let state = &mut data.state;

            match event {
                WinitEvent::Resized { size, scale_factor } => {
                    if state.frozen.is_some()
                        && output.current_mode().is_some_and(|m| m.size != size)
                    {
                        state.frozen = None;
                        state.selecting = false;
                        state.screenshot = false;
                        state.full_shots = 0;
                    }
                    output.change_current_state(
                        Some(Mode {
                            size,
                            refresh: 60_000,
                        }),
                        None,
                        Some(Scale::Fractional(scale_factor)),
                        None,
                    );
                    if state.isolation_enabled(){state.domain_outputs.sync_config(&output);}
                    state.reconfigure_lock_surface(&output);
                    state.update_mapped_surface_scales();
                }
                WinitEvent::Input(event) => state.process_input_event(event),
                WinitEvent::Focus(false) => {
                    // Winit filters synthetic key releases on parent blur.
                    // The matching physical release can go to another window.
                    use smithay::backend::input::Device;
                    state.retire_keyboard_device(&winit::WinitVirtualDevice.id());
                    state.flush_keyboard_delivery();
                }
                WinitEvent::Redraw => ready.set(true),
                WinitEvent::CloseRequested => state.loop_signal.stop(),
                _ => (),
            };
        })?;

    let output = render_output;
    let mut last_theme = None;
    let mut requested = false;
    backend.window().request_redraw();
    state.winit_wakeup = Some(Box::new(move |data| {
        let state = &mut data.state;
        if !redraw.replace(false) {
            requested = true;
            backend.window().request_redraw();
            return;
        }
        // A parent expose or resize requires a fresh swap even for a static scene.
        let probe = std::mem::take(&mut requested);
        crate::cursor::clear_deadline();
        state.repeat_control();
        let panel = crate::render::quick_panel_visible(state) && !state.locked
            && state.frozen.is_none() && !state.screen_off_due();
        mywm::media_time::refresh_visible(&state.media_refresh, &mut state.media_checked,
            Instant::now(), panel, state.internal_lock);
        if panel && state.radio_checked.elapsed() >= Duration::from_secs(4) {
            state.radio_checked = Instant::now();
            let _ = state.radio_refresh.try_send(());
        }
        state.check_display_timeout();
        state.display_request.take();
        if let Some(scale) = state.display_scale_request.take() {
            {
                output.change_current_state(
                    None,
                    None,
                    Some(Scale::Fractional(scale)),
                    None,
                );
                if state.isolation_enabled(){state.domain_outputs.sync_config(&output);}
                state.reconfigure_lock_surface(&output);
                state.frozen = None;
                state.selecting = false;
                state.update_mapped_surface_scales();
            }
        }

        state.space.refresh();
        state.retile();
        state.check_idle();
        state.flush_keyboard_delivery();
        state.set_output_active(!state.screen_off_due());
        for (buffer, notifier) in state.dmabuf_imports.drain() {
            if backend.renderer().validate_dmabuf(&buffer).is_ok() {
                let _ = notifier.successful::<MyWm>();
            } else {
                notifier.failed();
            }
        }
        let size = backend.window_size();
        let damage = Rectangle::from_size(size);
        let backend_size_for_capture = size;
        let scale = output.current_scale().fractional_scale();

        // Track the actual regular scene before capture readback
        // changes frozen state; successful backend submit owns it.
        if state.locked || state.frozen.is_some() || state.screen_off_due() {
            last_theme = None;
        }
        let mut sampled_desktop=false;
        let mut sampled_frozen=None;
        {
            let (renderer, mut framebuffer) = backend.bind().unwrap();
            match renderer.expire_validation_imports(std::time::Instant::now()) {
                Ok(_count) => {
                    #[cfg(debug_assertions)]
                    { state.stats.validation_import_evictions += _count; }
                },
                Err(e) => eprintln!("validation import cleanup: {e}"),
            }
            let desktop_needed=state.visibility.is_output_active()&&!state.locked&&state.frozen.is_none();
            if let Err(e) = hidden_imports.reclaim(state, renderer, false, desktop_needed) {
                eprintln!("hidden import cleanup: {e}");
            }
            #[cfg(debug_assertions)]
            if std::env::args().any(|a|a=="--test-cursor"){
                if let Err(e)=crate::cursor::verify_gpu(state,renderer,&mut framebuffer,&output,size){
                    eprintln!("CURSOR_GPU_TEST FAIL {e}");std::process::exit(1);
                }
                state.loop_signal.stop();return;
            }
            if state.screen_off_due() {
                let elements: Vec<smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement<GlesRenderer>>=Vec::new();
                damage_tracker.render_output(renderer,&mut framebuffer,0,&elements,[0.,0.,0.,1.]).unwrap();
            } else if state.internal_lock {
                let elements =
                    crate::render::lock_overlay(state, renderer, &output, &font);
                damage_tracker
                    .render_output(
                        renderer,
                        &mut framebuffer,
                        0,
                        &elements,
                        [0., 0., 0., 1.],
                    )
                    .unwrap();
            } else if state.locked {
                use smithay::backend::renderer::element::surface::{
                    render_elements_from_surface_tree, WaylandSurfaceRenderElement,
                };
                let elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>> = state
                    .lock_surface
                    .as_ref()
                    .filter(|s| s.alive())
                    .map(|s| {
                        render_elements_from_surface_tree(
                            renderer,
                            s.wl_surface(),
                            (0, 0),
                            scale,
                            1.,
                            smithay::backend::renderer::element::Kind::Unspecified,
                        )
                    })
                    .unwrap_or_default();
                damage_tracker
                    .render_output(
                        renderer,
                        &mut framebuffer,
                        0,
                        &elements,
                        [0., 0., 0., 1.],
                    )
                    .unwrap();
            } else {
                let mut overlays = crate::render::overlays(
                    state, renderer, &output, &font, true, true,
                );
                if let Some(f) = crate::render::frozen_element(state, renderer, &output)
                {
                    sampled_frozen=state.frozen.as_ref().map(|f|std::sync::Arc::downgrade(&f.0));
                    overlays.push(f);
                    damage_tracker
                        .render_output(
                            renderer,
                            &mut framebuffer,
                            0,
                            &overlays,
                            [0., 0., 0., 1.],
                        )
                        .unwrap();
                } else {
                    sampled_desktop=true;
                    let client_cursor=crate::cursor::client_elements(state,renderer,&output);
                    let cursor_first = crate::drag::cursor_first(&overlays);
                    let preview=crate::drag::preview(state, renderer, &output);
                    #[cfg(debug_assertions)]
                    let real_drag_elements=preview.iter().filter(|e|matches!(e,crate::drag::Overlay::Surface(_))).count();
                    let layers = crate::drag::front_layers(
                        client_cursor.into_iter().map(crate::drag::Overlay::Surface),
                        overlays.into_iter().map(crate::drag::Overlay::Memory),
                        cursor_first,
                        preview.into_iter(),
                    );
                    let mut desktop=smithay::desktop::space::space_render_elements(renderer,[&state.space],&output,1.).unwrap();
                    state.promote_ime_scene(&mut desktop);
                    let elements: Vec<_> = layers.map(NestedDesktopElement::Overlay)
                        .chain(desktop.into_iter().map(NestedDesktopElement::Space))
                        .collect();
                    // A parent frame completion also wakes calloop. Compare
                    // against the last submitted scene before swapping again.
                    // The actual back buffer still gets a full repaint.
                    let unchanged = probe && last_theme == Some(mywm::theme::revision())
                        && !needs_animation(state)
                        && damage_tracker.damage_output(1, &elements).unwrap().0.is_none()
                        && state.space.elements().eq(hidden_imports.presented_windows().iter())
                        && !awaiting_frame(state, hidden_imports.presented_windows());
                    #[cfg(debug_assertions)]
                    let unchanged = unchanged && drag_frame_probe.is_none();
                    if unchanged {
                        state.cleanup_domain_popups();
                        state.domain_displays.flush_all();
                        return;
                    }
                    last_theme = Some(mywm::theme::revision());
                    let _composed=damage_tracker.render_output(renderer,&mut framebuffer,0,&elements,mywm::theme::snapshot().background()).unwrap();
                    // Private debug oracle reads the actual normal render target,
                    // after the real overlay and scene are composed. Do not set
                    // screenshot/selecting or draw a second substitute scene.
                    #[cfg(debug_assertions)]
                    if let Some(probe)=drag_frame_probe.as_mut() {
                        let sample=(||->Result<(),Box<dyn std::error::Error>>{
                            if let Some(request)=probe.next_request()?{
                                _composed.sync.wait()?;
                                probe.reply(request,state,real_drag_elements,renderer,&framebuffer,size)?;
                            }
                            Ok(())
                        })();
                        if let Err(e)=sample{
                            eprintln!("private drag frame fixture: {e}");state.loop_signal.stop();return;
                        }
                    }
                }
                crate::render::capture(
                    state,
                    renderer,
                    &framebuffer,
                    backend_size_for_capture,
                    scale,
                    false,
                );
            }
        }
        {
            let (renderer, mut framebuffer) = backend.bind().unwrap();
            use smithay::backend::renderer::{Frame, Renderer};
            let frame = renderer
                .render(&mut framebuffer, size, Transform::Normal)
                .unwrap();
            let _ = frame.finish().unwrap();
        }
        if let Err(e) = backend.submit(Some(&[damage])) {
            eprintln!("display submission: {e}");
            state.loop_signal.stop();
            return;
        }
        #[cfg(debug_assertions)]
        {
            state.stats.validation_pending_imports = backend.renderer().validation_pending_count();
            let (pending, evictions, misses, grace) = backend.renderer().idle_import_stats();
            state.stats.idle_import_pending = pending;
            state.stats.idle_import_evictions = evictions;
            state.stats.idle_import_misses = misses;
            state.stats.idle_import_grace_seconds = grace;
        }
        hidden_imports.queued(state,sampled_desktop);
        hidden_imports.presented();
        state.visibility.frozen_scene.presented(sampled_frozen);
        #[cfg(debug_assertions)]
        if std::env::args().any(|a| a == "--test-capture")
            && state.selecting
            && state.frozen.is_some()
        {
            let (_, w, h, _) = state.frozen.as_ref().unwrap();
            state.capture_region = Some((
                (0., 0.).into(),
                (*w as f64 / scale / 2., *h as f64 / scale / 2.).into(),
            ));
            state.selecting = false;
            state.screenshot = true;
            let (renderer, framebuffer) = backend.bind().unwrap();
            crate::render::capture(state, renderer, &framebuffer, size, scale, false);
            drop(framebuffer);
            backend.window().request_redraw();
        }
        if let Some(confirmation) = state.lock_confirmation.take() {
            confirmation.lock();
        }
        if state.locked {
            if let Some(surface) = state.lock_surface.as_ref() {
                smithay::desktop::utils::send_frames_surface_tree(
                    surface.wl_surface(),
                    &output,
                    state.start_time.elapsed(),
                    Some(Duration::ZERO),
                    |_, _| Some(output.clone()),
                );
            }
            state.domain_displays.flush_all();
            backend.window().request_redraw();
            return;
        }

        if state.screen_off_due() {
            state.domain_displays.flush_all();
            backend.window().request_redraw();
            return;
        }
        crate::drag::frame(state, &output);
        hidden_imports.presented_windows().iter().filter(|window|state.window_order.contains(window)).for_each(|window| {
            window.send_frame(
                &output,
                state.start_time.elapsed(),
                Some(Duration::ZERO),
                |_, _| Some(output.clone()),
            )
        });

        state.space.refresh();
        state.cleanup_domain_popups();
        state.domain_displays.flush_all();

        if needs_animation(state) {
            backend.window().request_redraw();
        }
    }));

    Ok(())
}
