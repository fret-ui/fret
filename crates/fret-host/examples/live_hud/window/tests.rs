use std::{fs, io::Write, time::Duration};

use fret_core::{ChangeSource, KeyStroke, SeatId, layout::ViewportMetrics};
use fret_render::DrawCmd;
use fret_wgpu::PassTargetKey;

use super::super::{
    examples_dir,
    hud::{ATLAS, BLUEPRINT, SHADER, THEME},
};
use super::*;

const ROOT: SurfaceId = SurfaceId::ROOT;

fn key(key: KeyCode, repeat: bool) -> InputEvent {
    InputEvent::KeyDown {
        stroke: KeyStroke::logical(key, Default::default()),
        repeat,
    }
}

#[test]
fn escape_requires_an_unhandled_press_outside_the_editor_and_inspector() -> Result<()> {
    let (mut app, mut ui, mut text) = App::load(&examples_dir())?;
    let mut clipboard = ClipboardService::default();
    let mut escape = |app: &mut App, ui: &mut HostedSurface, repeat, consumed| {
        ui.settle_input_with_app(
            app,
            &mut clipboard,
            (HostWindowId::PRIMARY, ROOT),
            Some(&key(KeyCode::Escape, repeat)),
            &mut InputResponse::default().with(|r| r.consumed = consumed),
            &mut text,
        )
    };
    let editor = ui.tree.find_by_key(ui.root, "note").unwrap();
    assert!(ui.tree.set_focus_in(ui.root, editor));
    assert!(escape(&mut app, &mut ui, false, false).is_empty());
    ui.tree.clear_focus_for_seat(SeatId::PRIMARY);
    assert!(escape(&mut app, &mut ui, false, true).is_empty());
    assert!(escape(&mut app, &mut ui, true, false).is_empty());
    assert!(matches!(
        escape(&mut app, &mut ui, false, false).as_slice(),
        [HostCommand::Exit]
    ));
    assert!(app.intercept_input(ROOT, &mut ui, &key(KeyCode::Function(12), false)));
    assert!(escape(&mut app, &mut ui, false, false).is_empty());
    Ok(())
}

#[test]
fn published_skill_wakes_the_host_until_cooldown_finishes() -> Result<()> {
    let (mut app, mut ui, mut text) = App::load(&examples_dir())?;
    let shield = ui.tree.find_by_key(ui.root, "shield").unwrap();
    let action = ui.store.action_interner_mut().intern("hud.shield");
    ui.tree
        .emit_trigger(shield, action, None, ChangeSource::Gamepad, SeatId::PRIMARY);
    ui.settle_input_with_app(
        &mut app,
        &mut ClipboardService::default(),
        (HostWindowId::PRIMARY, ROOT),
        None,
        &mut InputResponse::default(),
        &mut text,
    );
    let now = Instant::now();
    app.advance(&mut ui, now);
    assert!(app.cooldown_wake.is_some());
    assert_eq!(ui.tree.wake_leases(ui.root).count(), 1);
    app.advance(&mut ui, now + Duration::from_secs(3));
    assert_eq!(ui.tree.wake_leases(ui.root).count(), 0);
    assert_eq!(
        ui.store
            .get(ui.store.find_path("hud.status").unwrap())
            .unwrap()
            .as_str(),
        Some("Ready")
    );
    Ok(())
}

fn context() -> Result<SharedGpuContext> {
    let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    descriptor.backends = wgpu::Backends::NOOP;
    descriptor.backend_options.noop = wgpu::NoopBackendOptions::enabled();
    let instance = wgpu::Instance::new(descriptor);
    let adapter = super::super::gpu::adapter(&instance, None)?;
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default()))?;
    let config =
        fret_host::SharedGpuConfig::new(instance, adapter, device, queue, Default::default());
    SharedGpuContext::from_shared(&config)?.ok_or_else(|| "failed to create test renderer".into())
}

#[test]
fn gamepad_inspector_receives_batches_and_presented_renderer_stats() -> Result<()> {
    let (mut app, mut ui, mut text) = App::load(&examples_dir())?;
    let mut gpu = context()?;
    let input = SurfaceFrameInput::new(ui.root, ViewportMetrics::new([800., 550.]), 1., 0.);
    let start = InputEvent::GamepadButton {
        seat: SeatId::PRIMARY,
        button: KeyCode::GamepadStart,
        pressed: true,
        repeat: false,
    };
    assert!(app.intercept_input(ROOT, &mut ui, &start));
    let mut toggles = fret_devtools::OverlayToggles::default();
    toggles.batches = true;
    app.hud.tools.set_overlays(toggles);
    assert!(app.wants_batch_trace(ROOT));
    let mut encoder = gpu
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("fret.live_hud.test_frame"),
        });
    app.before_frame(ROOT, &mut ui, &mut gpu, &mut encoder, input, &mut text);
    ui.step_with_app(ROOT, input, &mut text, &mut app)?;
    let mut pass = gpu.renderer.create_pass_state();
    gpu.renderer.prepare_with_resolver(
        &mut pass,
        &gpu.queue,
        ui.draw_list(),
        PassTargetKey::new(wgpu::TextureFormat::Bgra8UnormSrgb),
        input.render_surface(),
        &text,
    )?;
    assert!(pass.batch_trace().count() > 0);
    app.batch_trace(ROOT, &mut pass.batch_trace());
    let stats = pass.last_stats();
    let commands = app.presented(ROOT, HostWindowId::PRIMARY, stats);
    assert!(
        commands
            .iter()
            .any(|cmd| matches!(cmd, HostCommand::Redraw(ROOT)))
    );
    assert_eq!(
        app.hud.tools.renderer_stats(),
        Some(renderer_stats_snapshot(stats))
    );
    app.batch_trace(ROOT, &mut pass.batch_trace());
    assert!(app.presented(ROOT, HostWindowId::PRIMARY, stats).is_empty());
    Ok(())
}

#[test]
fn hosted_reload_and_gpu_recovery_keep_last_committed_material_and_atlas() -> Result<()> {
    let scratch = tempfile::tempdir()?;
    let root = scratch.path();
    fs::create_dir(root.join("hud_assets"))?;
    for file in [BLUEPRINT, THEME, SHADER, ATLAS, "hud_assets/hud_atlas.png"] {
        fs::copy(examples_dir().join(file), root.join(file))?;
    }
    let (mut app, mut ui, mut text) = App::load(root)?;
    let mut gpu = context()?;
    let input = SurfaceFrameInput::new(ui.root, ViewportMetrics::new([800., 550.]), 1., 0.);
    let mut frame = |app: &mut App, gpu: &mut SharedGpuContext| -> Result<Vec<HostCommand>> {
        let mut encoder = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("fret.live_hud.test_frame"),
            });
        app.before_frame(ROOT, &mut ui, gpu, &mut encoder, input, &mut text);
        if let Some(error) = app.failure.take() {
            return Err(error);
        }
        ui.step_with_app(ROOT, input, &mut text, app)?;
        assert!(
            ui.draw_list()
                .commands()
                .iter()
                .any(|cmd| matches!(cmd, DrawCmd::Sprite { paint: Some(_), .. }))
        );
        let active = app.resources.active_material().0;
        assert!(ui.draw_list().commands().iter().any(|cmd| {
            matches!(cmd, DrawCmd::CustomMaterial { material, .. } if *material == active)
        }));
        Ok(app.presented(ROOT, HostWindowId::PRIMARY, FrameStats::default()))
    };
    assert!(
        matches!(frame(&mut app, &mut gpu)?.as_slice(), [HostCommand::SetTitle {window: HostWindowId::PRIMARY, title}] if title == "Fret | Field operations | Material 1 | LiveOps 1")
    );
    assert!(frame(&mut app, &mut gpu)?.is_empty());
    let original = fs::read_to_string(root.join(SHADER))?;
    let mut edit = |file: &str, source: &str| -> Result<String> {
        let mut temp = tempfile::NamedTempFile::new()?;
        temp.write_all(source.as_bytes())?;
        temp.persist(root.join(file))?;
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(5));
            for command in frame(&mut app, &mut gpu)? {
                if let HostCommand::SetTitle { title, .. } = command {
                    return Ok(title);
                }
            }
        }
        Err("HUD edit did not reach before_frame".into())
    };
    let body = original.replace("glow_rgb, charged", "glow_rgb.bgr, charged");
    assert!(edit(SHADER, &body)?.contains("Material 2 | LiveOps 1"));
    assert!(
        edit(
            SHADER,
            &body.replace("0.08, 0.90, 0.62", "0.23, 0.67, 0.41")
        )?
        .contains("Material 2 | LiveOps 1")
    );
    let atlas = fs::read_to_string(root.join(ATLAS))?;
    assert!(edit(ATLAS, &atlas.replace("\"left\": 18", "\"left\": 14"))?.contains("LiveOps 2"));
    assert!(
        edit("hud_assets/hud_atlas.png", "invalid image")?.contains("LiveOps 2 (edit rolled back)")
    );
    assert!(edit(SHADER, "fn invalid_shader(")?.contains("Material 2 (edit rejected)"));
    let retained = app.resources.last_known_good_material().unwrap();
    let mut replacement = context()?;
    app.on_gpu_recovered(&mut replacement);
    assert!(
        matches!(frame(&mut app, &mut replacement)?.as_slice(), [HostCommand::SetTitle { title, .. }] if title.ends_with("Material 2 | LiveOps 2 (edit rolled back)"))
    );
    assert_eq!(app.resources.last_known_good_material(), Some(retained));
    assert_eq!(app.resources.active_material().1, Some([0.23, 0.67, 0.41]));
    assert_eq!(replacement.renderer.external_texture_count(), 1);
    for format in [
        wgpu::TextureFormat::Bgra8UnormSrgb,
        wgpu::TextureFormat::Rgba8UnormSrgb,
    ] {
        assert!(
            replacement
                .renderer
                .has_material_for_target("@hud/cooldown", PassTargetKey::new(format))
        );
    }
    Ok(())
}

#[test]
fn hosted_gamepad_east_cancels_devtools_pick_and_respects_device_identity() -> Result<()> {
    use fret_core::{ActiveInputDevice, InputDeviceId, PointerButton, PointerId, SeatId};
    let (mut app, mut ui, mut text) = App::load(&examples_dir())?;
    let input = SurfaceFrameInput::new(ui.root, ViewportMetrics::new([800., 550.]), 1., 0.);
    ui.step_with_app(ROOT, input, &mut text, &mut app)?;

    // Open DevTools via GamepadStart.
    let start = InputEvent::GamepadButton {
        seat: SeatId::PRIMARY,
        button: KeyCode::GamepadStart,
        pressed: true,
        repeat: false,
    };
    assert!(app.intercept_input_for_device(ROOT, &mut ui, InputDeviceId::DEFAULT, &start));
    assert!(app.hud.tools.is_open());
    ui.step_with_app(ROOT, input, &mut text, &mut app)?;

    // Enter DevTools pick mode and cancel it with GamepadEast.
    app.hud
        .tools
        .set_picking(&mut ui.tree, &mut ui.store, true)?;
    assert!(app.hud.tools.is_picking());
    let east = InputEvent::GamepadButton {
        seat: SeatId::PRIMARY,
        button: KeyCode::GamepadEast,
        pressed: true,
        repeat: false,
    };
    assert!(app.intercept_input_for_device(ROOT, &mut ui, InputDeviceId::DEFAULT, &east));
    assert!(!app.hud.tools.is_picking());

    // Device identity isolation during pick mode: device B's release must not cancel device A's press.
    app.hud
        .tools
        .set_picking(&mut ui.tree, &mut ui.store, true)?;
    assert!(app.hud.tools.is_picking());
    let dev_a = InputDeviceId(11);
    let dev_b = InputDeviceId(22);
    let down = InputEvent::PointerDown {
        id: PointerId::Mouse,
        button: PointerButton::Primary,
        point: [400.0, 275.0],
    };
    let up = InputEvent::PointerUp {
        id: PointerId::Mouse,
        button: PointerButton::Primary,
        point: [400.0, 275.0],
    };
    assert!(app.intercept_input_for_device(ROOT, &mut ui, dev_a, &down));
    assert!(!app.intercept_input_for_device(ROOT, &mut ui, dev_b, &up));
    assert!(app.intercept_input_for_device(ROOT, &mut ui, dev_a, &up));
    assert!(!app.hud.tools.is_picking());
    let _ = ActiveInputDevice::Gamepad;
    Ok(())
}

#[test]
fn hosted_devtools_before_frame_parks_without_bumping_store_revision() -> Result<()> {
    let (mut app, mut ui, mut text) = App::load(&examples_dir())?;
    let mut gpu = context()?;
    let input = SurfaceFrameInput::new(ui.root, ViewportMetrics::new([800., 550.]), 1., 0.);
    let open = InputEvent::KeyDown {
        stroke: fret_core::KeyStroke::logical(KeyCode::Function(12), Default::default()),
        repeat: false,
    };
    assert!(app.intercept_input_for_device(
        ROOT,
        &mut ui,
        fret_core::InputDeviceId::DEFAULT,
        &open
    ));
    // Initial frame publishes shader + atlas and flushes DevTools.
    ui.step_with_app(ROOT, input, &mut text, &mut app)?;
    let mut encoder = gpu
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
    app.before_frame(ROOT, &mut ui, &mut gpu, &mut encoder, input, &mut text);
    ui.step_with_app(ROOT, input, &mut text, &mut app)?;
    let _ = app.presented(ROOT, HostWindowId::PRIMARY, FrameStats::default());

    // Steady idle frame: before_frame must not mutate ui.store (preserving ReactiveDemand parking).
    let before_rev = ui.store.value_revision();
    let mut encoder = gpu
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
    app.before_frame(ROOT, &mut ui, &mut gpu, &mut encoder, input, &mut text);
    assert_eq!(ui.store.value_revision(), before_rev);
    Ok(())
}
