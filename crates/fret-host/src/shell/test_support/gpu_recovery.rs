use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::surface::{GPU_RECOVERY_ATTEMPTS, GPU_RETRY_DELAY, GPU_STABLE_PERIOD};

use fret_base::BaseRuntime;
use fret_core::{NodeKind, NodeStyle, UiTree};
use fret_data::DataStore;
use fret_render::{Color, DrawList, Rect, TextureId, UiSurface, UvRect};
use fret_wgpu::{PassTargetKey, TextureSamplerDesc, upload_srgb_sprite};

use super::*;
use crate::session::{
    HostConfig, HostedSurface,
    driver::Driver,
    native_backend_tests::gpu_pool::{GpuContext, isolated_gpu_with},
};

const TILE: TextureId = TextureId(19);
const INK: [u8; 4] = [188, 0, 0, 255];
const STRAIGHT_SPRITE: [u8; 8] = [255, 0, 0, 255, 0, 255, 0, 0];
const TIMEOUT: Duration = Duration::from_secs(5);

fn shared_device() -> Option<SharedGpuConfig> {
    shared_device_with_limits(wgpu::Limits::default(), wgpu::Backends::all())
}

fn shared_device_with_limits(
    required_limits: wgpu::Limits,
    backends: wgpu::Backends,
) -> Option<SharedGpuConfig> {
    let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    descriptor.backends = backends;
    let GpuContext {
        instance,
        adapter,
        device,
        queue,
    } = isolated_gpu_with(descriptor, |adapter| wgpu::DeviceDescriptor {
        required_features: adapter.features() & wgpu::Features::TIMESTAMP_QUERY,
        required_limits: required_limits.clone(),
        ..Default::default()
    })
    .ok()?;
    let required_features = device.features();
    Some(
        SharedGpuConfig::new(
            instance,
            adapter,
            device,
            queue,
            Arc::new(DeviceErrorState::default()),
        )
        .with_requirements(required_features, required_limits),
    )
}

fn primary_surface() -> HostedSurface {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    HostedSurface::new(tree, DataStore::new(), BaseRuntime::default(), root)
}

fn hosted(config: SharedGpuConfig) -> Result<HostSession, HostError> {
    HostSession::with_gpu(HostConfig::default(), primary_surface(), config)
}

fn driver<A: HostApp>(session: HostSession, app: A) -> Driver<A> {
    Driver::new(session, app)
}

fn schedule_loss(driver: &mut Driver<impl HostApp>) -> Instant {
    let now = Instant::now();
    driver.recover_gpu(now).unwrap();
    let retry = driver.gpu_recovery.deadline().unwrap();
    assert_eq!(retry, now + GPU_RETRY_DELAY);
    driver.recover_gpu(now).unwrap();
    assert_eq!(driver.gpu_recovery.deadline(), Some(retry));
    retry
}

fn pending_startup() -> (HostSession, mpsc::Sender<WarmupOutcome>) {
    let mut session = HostSession::new(
        HostConfig {
            backend: HostBackend::Cpu,
            ..Default::default()
        },
        primary_surface(),
    );
    session.config.backend = HostBackend::Auto;
    let (sender, ready) = mpsc::channel();
    session.gpu_warmup = Some(Box::new(GpuWarmup {
        ready,
        trace: None,
        deadline: Instant::now() + TIMEOUT,
        wake: Arc::default(),
    }));
    (session, sender)
}

#[test]
fn cancelled_and_suspended_startups_reject_late_worker_results() {
    for suspend in [false, true] {
        let (mut session, sender) = pending_startup();
        assert!(session.poll_gpu_warmup(Instant::now()).is_none());
        if suspend {
            session.suspend_graphics(&mut ());
        } else {
            session.release_gpu(false);
        }
        assert!(session.gpu_warmup.is_none());
        let (replacement, _live) = pending_startup();
        session.gpu_warmup = replacement.gpu_warmup;
        assert!(
            sender
                .send(WarmupOutcome::Failed {
                    primary_instance: None,
                    error: crate::surface::GpuError::new("late".into()),
                })
                .is_err()
        );
        assert!(session.poll_gpu_warmup(Instant::now()).is_none());
        assert!(session.rendering.instance.is_none() && session.windows.is_empty());
    }
}

#[test]
fn resume_during_initial_startup_restarts_windowless_warmup() {
    let (mut session, late) = pending_startup();
    session.suspend_graphics(&mut ());
    session.resume_graphics(&mut ()).unwrap();
    assert!(!session.rendering.gpu_suspended);
    assert!(session.gpu_warmup.is_some());
    assert!(session.rendering.instance.is_none() && session.rendering.gpu.is_none());
    assert!(
        late.send(WarmupOutcome::Failed {
            primary_instance: None,
            error: crate::surface::GpuError::new("late".into()),
        })
        .is_err()
    );
    session.release_gpu(false);
}

#[test]
fn startup_timeout_disconnect_and_driver_failure_are_terminal() {
    for failure in ["timed out", "stopped", "driver failed"] {
        let (mut session, sender) = pending_startup();
        let mut now = Instant::now();
        match failure {
            "timed out" => now = session.gpu_warmup.as_ref().unwrap().deadline,
            "stopped" => drop(sender),
            _ => sender
                .send(WarmupOutcome::Failed {
                    primary_instance: None,
                    error: crate::surface::GpuError::new(failure.into()),
                })
                .unwrap(),
        }
        let error = match session.poll_gpu_warmup(now).unwrap() {
            WarmupPoll::Fatal(error) => {
                assert_ne!(failure, "driver failed");
                error
            }
            WarmupPoll::FallbackEligible {
                primary_instance,
                error,
            } => {
                assert_eq!(failure, "driver failed");
                assert!(primary_instance.is_none());
                error
            }
            WarmupPoll::Ready(_) => panic!("expected warmup failure for {failure}"),
        };
        assert!(error.to_string().contains(failure));
        assert!(session.gpu_warmup.is_none());
        assert!(session.rendering.gpu.is_none());
        assert_eq!(
            session.prefers_hardware_gpu(),
            cfg!(feature = "backend-cpu")
        );
    }
}

#[test]
fn backend_tiers_defer_gl_unless_explicit_or_sole_backend() {
    use wgpu::Backends;
    let enabled = Backends::VULKAN | Backends::GL | Backends::NOOP;
    assert_eq!(
        BackendTiers::resolve(None, enabled),
        BackendTiers {
            primary: Backends::VULKAN | Backends::NOOP,
            fallback: Backends::GL,
        }
    );
    assert_eq!(
        BackendTiers::resolve(Some(Backends::GL), enabled),
        BackendTiers {
            primary: Backends::GL,
            fallback: Backends::empty(),
        }
    );
    assert_eq!(
        BackendTiers::resolve(Some(Backends::VULKAN), enabled),
        BackendTiers {
            primary: Backends::VULKAN,
            fallback: Backends::empty(),
        }
    );
    assert_eq!(
        BackendTiers::resolve(None, Backends::GL),
        BackendTiers {
            primary: Backends::GL,
            fallback: Backends::empty(),
        }
    );
    assert_eq!(
        BackendTiers::resolve(None, Backends::METAL),
        BackendTiers {
            primary: Backends::METAL,
            fallback: Backends::empty(),
        }
    );
}

#[test]
fn consecutive_losses_back_off_even_when_every_replacement_succeeds() {
    let mut recovery = GpuRecovery::default();
    let mut now = Instant::now();
    for delay in [250, 500, 1_000, 2_000].map(Duration::from_millis) {
        let lost = Arc::new(DeviceErrorState::default());
        recovery.begin(Arc::clone(&lost), now, "loss").unwrap();
        let due = now + delay;
        assert_eq!(recovery.deadline(), Some(due));
        assert!(recovery.take_due(due - Duration::from_millis(1)).is_none());
        assert!(Arc::ptr_eq(&recovery.take_due(due).unwrap(), &lost));
        assert!(recovery.take_due(due).is_none());
        recovery.recovered(due);
        now = due + Duration::from_millis(1);
    }
    let lost = Arc::new(DeviceErrorState::default());
    assert!(
        matches!(recovery.begin(lost, now, "fifth loss"), Err(error) if error.message().contains("exhausted after 4 attempts") && error.message().contains("fifth loss"))
    );
    assert!(recovery.deadline().is_none());
}

#[test]
fn a_stable_replacement_restores_the_initial_cooldown() {
    let mut recovery = GpuRecovery::default();
    let lost = Arc::new(DeviceErrorState::default());
    let now = Instant::now();
    recovery
        .begin(Arc::clone(&lost), now, "first loss")
        .unwrap();
    let recovered = now + GPU_RETRY_DELAY;
    assert!(recovery.take_due(recovered).is_some());
    recovery.recovered(recovered);

    let later = recovered + GPU_STABLE_PERIOD;
    recovery.begin(lost, later, "new loss").unwrap();
    assert_eq!(recovery.deadline(), Some(later + GPU_RETRY_DELAY));
}

#[test]
fn destroying_the_old_device_during_backoff_preserves_the_recovery_request() {
    let (Some(config), Some(replacement)) = (shared_device(), shared_device()) else {
        return;
    };
    let errors = Arc::clone(&config.errors);
    let replacement_errors = Arc::clone(&replacement.errors);
    let mut session = hosted(config).unwrap();
    session.ensure_gpu(None).unwrap();
    let mut driver = driver(
        session,
        Engine {
            expected_loss: Some(Arc::clone(&errors)),
            replacement: Some(replacement),
            ..Engine::default()
        },
    );
    errors.request_recovery("GPU allocation failed");
    let retry = schedule_loss(&mut driver);
    errors.report_loss(
        wgpu::DeviceLostReason::Destroyed,
        "engine released the old device",
    );
    assert!(errors.needs_recovery());
    assert_eq!(errors.latest().as_deref(), Some("GPU allocation failed"));
    driver
        .recover_gpu(retry - Duration::from_millis(1))
        .unwrap();
    assert_eq!(driver.gpu_recovery.deadline(), Some(retry));
    assert_eq!(driver.app.requested, 0);

    driver.recover_gpu(retry).unwrap();
    assert_eq!(driver.app.requested, 1);
    assert_eq!(driver.app.recovered, 1);
    assert_eq!(driver.app.purged, 1);
    assert!(driver.gpu_recovery.deadline().is_none());
    let gpu = driver.session.rendering.gpu.as_mut().unwrap();
    assert!(Arc::ptr_eq(&gpu.errors, &replacement_errors));
    assert_sprite_ink(present_pixel(gpu));
}

#[cfg(feature = "vello")]
#[test]
fn host_vello_eviction_removes_the_layer_and_its_texture_registration() {
    use crate::session::VectorFrame;
    use fret_wgpu::{VelloLayerId, VelloLayerRenderer, vello_layer::vello_gpu};

    let Some(config) = shared_device() else {
        return;
    };
    let mut host = hosted(config).unwrap();
    host.ensure_gpu(None).unwrap();
    let gpu = host.rendering.gpu.as_mut().unwrap();
    let layers = host
        .rendering
        .vectors
        .insert(VelloLayerRenderer::new(&gpu.device, &gpu.queue));
    let scene = vello_gpu::Scene::new(17, 15);
    let bindings = vello_gpu::TextureBindings::new();
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    let screen = UiSurface::Offscreen {
        width: 17.0,
        height: 15.0,
        scale_factor: 1.0,
    };
    let mut prepass = layers.begin_prepass();
    let uv = VectorFrame::new(&mut prepass, &mut encoder, screen)
        .render(TILE, 1, &scene, &bindings, Default::default())
        .unwrap();
    assert!(uv.u1 < 1.0);
    let mut registry = gpu.renderer.texture_transaction();
    let staged = prepass
        .stage_registry(|id, desc| registry.stage(TextureId(id.0), desc))
        .unwrap();
    let submission =
        fret_wgpu::SubmissionReceipt::from_submit(gpu.queue.submit([encoder.finish()]));
    registry.submitted(&submission).unwrap();
    staged.submitted(&submission);
    assert_eq!(gpu.renderer.external_texture_count(), 1);
    assert!(layers.external_texture(VelloLayerId(TILE.0)).is_some());

    assert!(host.remove_vello_layer(TILE));
    assert!(!host.remove_vello_layer(TILE));
    assert!(
        host.rendering
            .vectors
            .as_ref()
            .unwrap()
            .external_texture(VelloLayerId(TILE.0))
            .is_none()
    );
    assert_eq!(
        host.rendering
            .gpu
            .as_ref()
            .unwrap()
            .renderer
            .external_texture_count(),
        0
    );
}

#[derive(Default)]
struct Engine {
    expected_loss: Option<Arc<DeviceErrorState>>,
    replacement: Option<SharedGpuConfig>,
    purged: u32,
    requested: u32,
    recovered: u32,
}

impl HostApp for Engine {
    fn purge_gpu_resources(&mut self) {
        self.purged += 1;
    }

    fn recover_shared_gpu(&mut self, lost: &DeviceErrorState) -> Option<SharedGpuConfig> {
        assert!(lost.is_lost());
        if let Some(expected) = &self.expected_loss {
            assert!(std::ptr::eq(lost, expected.as_ref()));
        }
        self.requested += 1;
        self.replacement.take()
    }

    fn on_gpu_recovered(&mut self, gpu: &mut SharedGpuContext) {
        assert_eq!(gpu.renderer.external_texture_count(), 0);
        self.recovered += 1;
        let desc = upload_srgb_sprite(
            &gpu.device,
            &gpu.queue,
            Some("Restored sprite"),
            [2, 1],
            &[&STRAIGHT_SPRITE],
            TextureSamplerDesc::LINEAR,
        )
        .unwrap();
        gpu.renderer.register_external_texture(TILE, desc).unwrap();
    }
}

fn assert_sprite_ink(pixel: [u8; 4]) {
    assert!(pixel[0].abs_diff(INK[0]) <= 1, "SDR sprite ink {pixel:?}");
    assert_eq!(pixel[1..], INK[1..]);
}

fn present_pixel(gpu: &mut SharedGpuContext) -> [u8; 4] {
    present_texture_pixel(gpu, TILE, wgpu::Color::BLACK)
}

fn present_texture_pixel(
    gpu: &mut SharedGpuContext,
    texture: TextureId,
    clear: wgpu::Color,
) -> [u8; 4] {
    let mut list = DrawList::new();
    list.push_sprite(
        Rect::new(0.0, 0.0, 1.0, 1.0),
        texture,
        UvRect::FULL,
        Color::WHITE,
        Default::default(),
    );
    let mut state = gpu.renderer.create_pass_state();
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let size = wgpu::Extent3d {
        width: 1,
        height: 1,
        depth_or_array_layers: 1,
    };
    let screen = UiSurface::ScreenOverlay {
        width: 1.0,
        height: 1.0,
        scale_factor: 1.0,
    };
    gpu.renderer
        .prepare(
            &mut state,
            &gpu.queue,
            &list,
            PassTargetKey::new(format),
            screen,
        )
        .unwrap();
    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Recovered UI readback"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let view = texture.create_view(&Default::default());
    let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 4,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut commands = gpu.device.create_command_encoder(&Default::default());
    {
        let mut pass = commands.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(clear),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        gpu.renderer
            .render_screen(
                &state,
                &mut fret_wgpu::UiRenderPass::new(&mut pass, [size.width, size.height]),
            )
            .unwrap();
    }
    commands.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: Default::default(),
        },
        size,
    );
    let submission = gpu.queue.submit([commands.finish()]);
    let (tx, rx) = mpsc::channel();
    buffer.map_async(wgpu::MapMode::Read, .., move |result| {
        let _ = tx.send(result);
    });
    gpu.device
        .poll(wgpu::PollType::Wait {
            submission_index: submission,
            timeout: Some(TIMEOUT),
        })
        .unwrap();
    rx.recv_timeout(TIMEOUT).unwrap().unwrap();
    buffer.get_mapped_range(..).unwrap()[..4]
        .try_into()
        .unwrap()
}

#[test]
fn shared_device_recovery_rebuilds_premultiplied_sprites_and_renders_pixels() {
    let (Some(config), Some(replacement)) = (shared_device(), shared_device()) else {
        return;
    };
    let old = config.device.clone();
    let errors = Arc::clone(&config.errors);
    let instance = replacement.instance.clone();
    let device = replacement.device.clone();
    let queue = replacement.queue.clone();
    let replacement_errors = Arc::clone(&replacement.errors);
    let mut session = hosted(config).unwrap();
    session.ensure_gpu(None).unwrap();
    let initial = session.rendering.gpu.as_mut().unwrap();
    assert_eq!(initial.device, old);
    assert!(Arc::ptr_eq(&initial.errors, &errors));
    let mut app = Engine {
        expected_loss: Some(Arc::clone(&errors)),
        replacement: Some(replacement),
        ..Engine::default()
    };
    app.on_gpu_recovered(initial);
    assert_sprite_ink(present_pixel(initial));
    app.recovered = 0;
    #[cfg(feature = "vello")]
    {
        use fret_wgpu::vello_layer::{
            VelloLayerId,
            vello_gpu::{Scene, TextureBindings},
        };
        let mut vectors = fret_wgpu::VelloLayerRenderer::new(&initial.device, &initial.queue);
        let mut commands = initial.device.create_command_encoder(&Default::default());
        let mut prepass = vectors.begin_prepass();
        assert!(
            prepass
                .render(
                    &mut commands,
                    VelloLayerId(3),
                    0,
                    &Scene::new(8, 8),
                    &TextureBindings::default(),
                    Default::default(),
                )
                .unwrap()
        );
        let index =
            fret_wgpu::SubmissionReceipt::from_submit(initial.queue.submit([commands.finish()]));
        prepass.submitted(&index);
        assert!(vectors.external_texture(VelloLayerId(3)).is_some());
        session.rendering.vectors = Some(vectors);
    }

    errors.report_loss(wgpu::DeviceLostReason::Unknown, "simulated adapter reset");
    let mut driver = driver(session, app);
    let retry = schedule_loss(&mut driver);
    assert_eq!(driver.app.purged, 1);
    assert_eq!(driver.app.requested, 0);
    driver.recover_gpu(retry).unwrap();
    assert_eq!(driver.app.requested, 1);
    assert_eq!(driver.app.recovered, 1);
    assert_eq!(driver.session.rendering.instance.as_ref(), Some(&instance));
    let replacement = driver.session.rendering.gpu.as_mut().unwrap();
    assert_eq!(replacement.device, device);
    assert_eq!(replacement.queue, queue);
    assert!(Arc::ptr_eq(&replacement.errors, &replacement_errors));
    assert_sprite_ink(present_pixel(replacement));
    println!("Recovery sprite readback {INK:?} on both devices");
    #[cfg(feature = "vello")]
    assert!(
        driver
            .session
            .rendering
            .vectors
            .as_ref()
            .unwrap()
            .external_texture(fret_wgpu::VelloLayerId(3))
            .is_none()
    );
    errors.report_loss(wgpu::DeviceLostReason::Unknown, "duplicate adapter reset");
    driver.recover_gpu(Instant::now()).unwrap();
    assert_eq!(driver.app.purged, 1);
    assert_eq!(driver.app.recovered, 1);
    assert!(driver.gpu_recovery.deadline().is_none());
}

#[test]
fn already_lost_shared_startup_waits_for_the_engines_replacement() {
    let (Some(config), Some(replacement)) = (shared_device(), shared_device()) else {
        return;
    };
    let errors = Arc::clone(&config.errors);
    errors.report_loss(
        wgpu::DeviceLostReason::Unknown,
        "lost before opening a window",
    );
    let mut session = hosted(config).unwrap();
    session.ensure_gpu(None).unwrap();
    assert!(session.rendering.gpu.is_none());
    assert!(Arc::ptr_eq(session.lost_gpu().unwrap(), &errors));
    let app = Engine {
        expected_loss: Some(errors),
        ..Engine::default()
    };
    let mut driver = driver(session, app);

    let first_try = schedule_loss(&mut driver);
    driver.recover_gpu(first_try).unwrap();
    assert_eq!(driver.app.requested, 1);
    assert_eq!(driver.app.recovered, 0);
    assert!(driver.session.rendering.instance.is_none());
    driver.session.ensure_gpu(None).unwrap();
    assert!(driver.session.rendering.gpu.is_none());

    let device = replacement.device.clone();
    driver.app.replacement = Some(replacement);
    let next_try = driver.gpu_recovery.deadline().unwrap();
    driver.recover_gpu(next_try).unwrap();
    assert_eq!(driver.app.purged, 1);
    assert_eq!(driver.app.requested, 2);
    assert_eq!(driver.app.recovered, 1);
    let gpu = driver.session.rendering.gpu.as_mut().unwrap();
    assert_eq!(gpu.device, device);
    assert_sprite_ink(present_pixel(gpu));
}

#[test]
fn shared_recovery_rejects_reported_loss_and_weaker_device_limits() {
    let (Some(config), Some(weaker)) = (
        shared_device(),
        shared_device_with_limits(wgpu::Limits::downlevel_defaults(), wgpu::Backends::all()),
    ) else {
        return;
    };
    let lost = Arc::clone(&config.errors);
    lost.report_loss(wgpu::DeviceLostReason::Unknown, "already lost");
    let mut app = Engine {
        replacement: Some(weaker),
        ..Engine::default()
    };
    let mut session = hosted(config).unwrap();
    assert!(matches!(
        session.recover_gpu(&mut app, &lost),
        Err(HostError::Gpu(error)) if error.contains("required features and limits")
    ));
    assert!(session.rendering.gpu.is_none());

    let Some(replacement) = shared_device() else {
        return;
    };
    replacement
        .errors
        .report_loss(wgpu::DeviceLostReason::Unknown, "lost candidate");
    app.replacement = Some(replacement);
    assert!(matches!(
        session.recover_gpu(&mut app, &lost),
        Err(HostError::Gpu(error)) if error.contains("already lost")
    ));
    assert!(session.rendering.gpu.is_none());
    assert_eq!(app.recovered, 0);
}

#[test]
fn shared_recovery_exhausts_the_retry_budget_without_adopting_a_private_gpu() {
    struct NoReplacement;
    impl HostApp for NoReplacement {
        fn on_gpu_recovered(&mut self, _: &mut SharedGpuContext) {
            panic!("the host installed a GPU the engine did not supply");
        }
    }

    let Some(config) = shared_device() else {
        return;
    };
    config
        .errors
        .report_loss(wgpu::DeviceLostReason::Unknown, "lost shared GPU");
    let mut driver = driver(hosted(config).unwrap(), NoReplacement);
    let first = schedule_loss(&mut driver);
    driver.recover_gpu(first).unwrap();
    for _ in 1..GPU_RECOVERY_ATTEMPTS - 1 {
        let at = driver.gpu_recovery.deadline().unwrap();
        driver.recover_gpu(at).unwrap();
        assert!(driver.session.rendering.gpu.is_none());
    }
    let at = driver.gpu_recovery.deadline().unwrap();
    assert!(
        matches!(driver.recover_gpu(at), Err(HostError::Gpu(error)) if error.contains("recovery exhausted") && error.contains("unavailable"))
    );
    assert!(driver.session.rendering.gpu.is_none());
    assert!(driver.gpu_recovery.deadline().is_none());
}

#[test]
fn loss_during_app_rebuild_cools_down_before_retrying_the_engine() {
    struct ImmediateLoss(Engine);
    impl HostApp for ImmediateLoss {
        fn recover_shared_gpu(&mut self, lost: &DeviceErrorState) -> Option<SharedGpuConfig> {
            self.0.recover_shared_gpu(lost)
        }

        fn on_gpu_recovered(&mut self, gpu: &mut SharedGpuContext) {
            self.0.recovered += 1;
            gpu.errors
                .report_loss(wgpu::DeviceLostReason::Unknown, "lost in rebuild");
        }
    }
    let (Some(config), Some(replacement)) = (shared_device(), shared_device()) else {
        return;
    };
    config
        .errors
        .report_loss(wgpu::DeviceLostReason::Unknown, "initial loss");
    let app = ImmediateLoss(Engine {
        replacement: Some(replacement),
        ..Engine::default()
    });
    let mut driver = driver(hosted(config).unwrap(), app);
    let retry = schedule_loss(&mut driver);
    driver.recover_gpu(retry).unwrap();
    assert_eq!(driver.app.0.recovered, 1);
    assert!(driver.session.rendering.gpu.is_none());
    let next = driver.gpu_recovery.deadline().unwrap();
    driver.recover_gpu(next - Duration::from_millis(1)).unwrap();
    assert_eq!(driver.app.0.requested, 1);
    driver.recover_gpu(next).unwrap();
    assert_eq!(driver.app.0.requested, 2);
    assert_eq!(driver.app.0.recovered, 1);
}

#[test]
fn host_owned_recovery_rebuilds_the_instance_and_device() {
    let mut session = HostSession::new(HostConfig::default(), primary_surface());
    let warmup = session.gpu_warmup.take().unwrap();
    let (instance, gpu) = match warmup.ready.recv_timeout(TIMEOUT).unwrap() {
        WarmupOutcome::Ready(instance, gpu) => (instance, gpu),
        WarmupOutcome::Failed { error, .. } => {
            eprintln!("Host GPU recovery requires a GPU adapter: {error}");
            return;
        }
    };
    session.rendering.instance = Some(instance);
    session.install_gpu(*gpu);
    let instance = session.rendering.instance.clone();
    let gpu = session.rendering.gpu.as_ref().unwrap();
    let device = gpu.device.clone();
    let errors = Arc::clone(&gpu.errors);
    errors.report_loss(wgpu::DeviceLostReason::Unknown, "lost host GPU");
    let mut driver = driver(session, Engine::default());
    let retry = schedule_loss(&mut driver);
    driver.recover_gpu(retry).unwrap();

    assert_ne!(driver.session.rendering.instance, instance);
    assert_eq!(driver.app.requested, 0);
    assert_eq!(driver.app.recovered, 1);
    // WGPU resource IDs can compare equal across different instances.
    device.destroy();
    let gpu = driver.session.rendering.gpu.as_mut().unwrap();
    assert!(!Arc::ptr_eq(&gpu.errors, &errors));
    assert_sprite_ink(present_pixel(gpu));
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
#[test]
#[ignore = "requires a native desktop session and GPU"]
fn live_windows_recreate_surfaces_and_can_open_during_device_loss() {
    use winit::application::ApplicationHandler;
    use winit::event_loop::{ActiveEventLoop, EventLoop};
    #[cfg(target_os = "windows")]
    use winit::platform::windows::EventLoopBuilderExtWindows;
    #[cfg(target_os = "linux")]
    use winit::platform::x11::EventLoopBuilderExtX11;

    use crate::HostWindowId;
    use crate::session::window::{WindowOptions, window_attributes};

    use crate::session::HostEventProxy;

    struct Smoke {
        proxy: Option<HostEventProxy>,
        pending: Option<(HostSession, [winit::window::WindowId; 2])>,
    }
    impl ApplicationHandler for Smoke {
        fn can_create_surfaces(&mut self, event_loop: &dyn ActiveEventLoop) {
            // A blocked worker must not retain a native surface or delay close.
            let (mut blocked, late) = pending_startup();
            blocked.proxy = self.proxy.clone();
            let primary = HostWindowId::PRIMARY;
            blocked
                .open(
                    event_loop,
                    primary,
                    window_attributes(&blocked.config),
                    WindowOptions::from(&blocked.config),
                )
                .unwrap();
            let native = Arc::downgrade(&blocked.windows[&primary].window);
            assert!(blocked.windows[&primary].gpu.is_none());
            blocked.retire(event_loop, primary);
            assert!(blocked.gpu_warmup.is_none());
            drop(blocked);
            assert!(native.upgrade().is_none());
            assert!(
                late.send(WarmupOutcome::Failed {
                    primary_instance: None,
                    error: crate::surface::GpuError::new("late".into()),
                })
                .is_err()
            );
            #[cfg(feature = "backend-cpu")]
            {
                let (mut fallback, _hung) = pending_startup();
                fallback.proxy = self.proxy.clone();
                fallback
                    .open(
                        event_loop,
                        primary,
                        window_attributes(&fallback.config),
                        WindowOptions::from(&fallback.config),
                    )
                    .unwrap();
                let deadline = fallback.gpu_warmup.as_ref().unwrap().deadline;
                fallback.advance_gpu_startup(event_loop, deadline).unwrap();
                assert!(fallback.windows[&primary].cpu.is_some());
                assert!(fallback.rendering.cpu.is_some());
            }
            let mut session = HostSession::new(HostConfig::default(), primary_surface());
            session.proxy = self.proxy.take();
            let attributes = window_attributes(&session.config);
            let options = WindowOptions::from(&session.config);
            let ids = [HostWindowId::PRIMARY, HostWindowId(2)];
            let before = ids.map(|id| {
                session
                    .open(event_loop, id, attributes.clone(), options)
                    .unwrap();
                session.windows[&id].window.id()
            });
            self.pending = Some((session, before));
        }

        fn about_to_wait(&mut self, event_loop: &dyn ActiveEventLoop) {
            let Some((mut session, before)) = self.pending.take() else {
                return;
            };
            session
                .advance_gpu_startup(event_loop, Instant::now())
                .unwrap();
            if let Some(warmup) = &session.gpu_warmup {
                event_loop
                    .set_control_flow(winit::event_loop::ControlFlow::WaitUntil(warmup.deadline));
                self.pending = Some((session, before));
                return;
            }
            let ids = [HostWindowId::PRIMARY, HostWindowId(2)];
            let attributes = window_attributes(&session.config);
            let options = WindowOptions::from(&session.config);
            let old_instance = session.rendering.instance.clone();
            let old_device = session.rendering.gpu.as_ref().unwrap().device.clone();
            session.rendering.gpu.as_ref().unwrap().errors.report_loss(
                wgpu::DeviceLostReason::Unknown,
                "test reset with live windows",
            );

            let waiting = HostWindowId(3);
            session
                .open(event_loop, waiting, attributes, options)
                .unwrap();
            let original = session.windows[&waiting].window.id();
            assert!(session.windows[&waiting].gpu.is_none());

            let mut driver = driver(session, Engine::default());
            let retry = schedule_loss(&mut driver);
            driver.recover_gpu(retry).unwrap();
            assert_eq!(driver.app.recovered, 1);
            assert_ne!(driver.session.rendering.instance, old_instance);
            old_device.destroy();
            let recovered = driver.session.rendering.gpu.as_ref().unwrap();
            recovered.device.poll(wgpu::PollType::Poll).unwrap();
            assert!(recovered.errors.latest().is_none());
            for (id, native) in ids.into_iter().zip(before) {
                let window = &driver.session.windows[&id];
                assert_eq!(window.window.id(), native);
                let graphics = window.gpu.as_ref().unwrap();
                assert!(
                    !graphics
                        .surface
                        .get_capabilities(recovered.adapter())
                        .formats
                        .is_empty()
                );
                assert_eq!(
                    graphics.surface.get_configuration().as_ref(),
                    Some(&graphics.config)
                );
            }
            let opened_while_lost = &driver.session.windows[&waiting];
            assert_eq!(opened_while_lost.window.id(), original);
            assert!(
                opened_while_lost
                    .gpu
                    .as_ref()
                    .unwrap()
                    .surface
                    .get_configuration()
                    .is_some()
            );
            assert_sprite_ink(present_pixel(
                driver.session.rendering.gpu.as_mut().unwrap(),
            ));
            let gpu = driver.session.rendering.gpu.as_ref().unwrap();
            gpu.device.destroy();
            let _ = gpu.device.poll(wgpu::PollType::Poll);
            assert!(gpu.errors.is_destroyed());
            driver.recover_gpu(Instant::now()).unwrap();
            for id in ids {
                let window = &driver.session.windows[&id];
                driver.window_event(
                    event_loop,
                    window.window.id(),
                    winit::event::WindowEvent::RedrawRequested,
                );
            }
            driver.about_to_wait(event_loop);
            assert!(driver.gpu_recovery.deadline().is_none());
            assert_eq!(driver.app.purged, 1);
            assert!(!driver.session.exiting && driver.session.fatal.is_none());
            for id in ids.into_iter().chain([waiting]) {
                assert!(!driver.session.windows[&id].retiring);
            }
            driver.session.suspend_graphics(&mut driver.app);
            driver.session.resume_graphics(&mut driver.app).unwrap();
            assert!(driver.session.rendering.gpu.is_none());
            assert!(driver.session.lost_gpu().unwrap().is_destroyed());
            event_loop.exit();
        }

        fn window_event(
            &mut self,
            _: &dyn ActiveEventLoop,
            _: winit::window::WindowId,
            _: winit::event::WindowEvent,
        ) {
        }
    }

    let mut builder = EventLoop::builder();
    builder.with_any_thread(true);
    let mut events = builder.build().unwrap();
    let (proxy, _receiver) = HostEventProxy::channel(events.create_proxy());
    let mut smoke = Smoke {
        proxy: Some(proxy),
        pending: None,
    };
    events
        .run_on_demand_ext()
        .unwrap()
        .run_app_on_demand(&mut smoke)
        .unwrap();
    assert!(smoke.proxy.is_none() && smoke.pending.is_none());
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
#[test]
#[ignore = "requires a native desktop session and GPU"]
fn oversized_unused_upload_cannot_block_two_windows_after_gpu_replacement() {
    use fret_core::behaviors::KeepLifecycle;
    use winit::application::ApplicationHandler;
    use winit::event::WindowEvent;
    use winit::event_loop::{ActiveEventLoop, EventLoop};
    #[cfg(target_os = "windows")]
    use winit::platform::windows::EventLoopBuilderExtWindows;
    #[cfg(target_os = "linux")]
    use winit::platform::x11::EventLoopBuilderExtX11;
    use winit::window::WindowId;

    use crate::session::{
        HostEventProxy,
        window::{WindowOptions, window_attributes},
    };
    use crate::{HostWindowId, SurfaceId};

    const LIMIT: u32 = 2048;
    const OVERSIZED: TextureId = TextureId(91);
    const RGBA: [u8; 4] = [255, 128, 0, 255];

    struct Smoke(Option<HostEventProxy>);

    impl ApplicationHandler for Smoke {
        fn can_create_surfaces(&mut self, events: &dyn ActiveEventLoop) {
            let proxy = self.0.take().unwrap();
            // Exercise native DXGI swapchains on Windows. Vulkan WSI can use D3D12
            // interop whose driver-owned work outlives a simulated device reset.
            let backends = if cfg!(target_os = "windows") {
                wgpu::Backends::DX12
            } else {
                wgpu::Backends::all()
            };
            let mut initial = shared_device_with_limits(wgpu::Limits::default(), backends)
                .expect("initial hardware device");
            let limits = wgpu::Limits {
                max_texture_dimension_2d: LIMIT,
                ..wgpu::Limits::default()
            };
            let replacement = shared_device_with_limits(limits.clone(), backends)
                .expect("replacement hardware device");
            initial.required_limits = limits;
            let errors = Arc::clone(&initial.errors);
            let old_device = initial.device.clone();
            let old_queue = initial.queue.clone();
            let mut session = hosted(initial).unwrap();
            session.config.width = 128;
            session.config.height = 96;
            session.proxy = Some(proxy);
            let attributes = window_attributes(&session.config);
            let options = WindowOptions::from(&session.config);
            let ids = [HostWindowId::PRIMARY, HostWindowId(2)];
            let surfaces = [SurfaceId::ROOT, SurfaceId(2)];
            session.surfaces.insert(
                surfaces[1],
                (Box::new(primary_surface()), KeepLifecycle::Destroy),
            );
            let native = ids.map(|id| {
                session
                    .open(events, id, attributes.clone(), options)
                    .unwrap();
                session.windows[&id].window.id()
            });
            for (id, surface) in ids.into_iter().zip(surfaces) {
                session.windows.get_mut(&id).unwrap().pending = Some(surface);
            }

            let uploads = &mut session.rendering.uploads;
            uploads.upload_rgba8(TILE, 1, 1, &RGBA).unwrap();
            let large = vec![255; (LIMIT as usize + 1) * 4];
            uploads
                .upload_rgba8(OVERSIZED, LIMIT + 1, 1, &large)
                .unwrap();
            let revision = uploads.revision();
            let mut driver = driver(
                session,
                Engine {
                    replacement: Some(replacement),
                    ..Default::default()
                },
            );

            errors.report_loss(wgpu::DeviceLostReason::Unknown, "switch to a smaller GPU");
            let retry = schedule_loss(&mut driver);
            driver.recover_gpu(retry).unwrap();
            assert_eq!(driver.app.recovered, 1);
            assert!(
                driver
                    .session
                    .rendering
                    .uploads
                    .upload_rgba8(TILE, LIMIT + 1, 1, &large)
                    .is_err()
            );
            assert_eq!(driver.session.rendering.uploads.revision(), revision);
            for (id, native) in ids.into_iter().zip(native) {
                driver.window_event(events, native, WindowEvent::RedrawRequested);
                let window = &driver.session.windows[&id];
                assert_eq!(window.window.id(), native);
                assert!(!window.retiring);
                assert_eq!(window.texture_revision, revision);
            }
            let gpu = driver.session.rendering.gpu.as_mut().unwrap();
            assert!(!gpu.errors.is_lost());
            assert!(
                gpu.errors
                    .latest()
                    .unwrap()
                    .contains("exceeds the GPU's 2D texture limit")
            );
            assert_eq!(gpu.renderer.external_texture_count(), 2);
            assert_eq!(present_pixel(gpu), RGBA);
            assert_eq!(
                present_texture_pixel(gpu, OVERSIZED, wgpu::Color::TRANSPARENT),
                [0; 4]
            );
            // The loss is synthetic. The engine owns the original queue and device
            // until the host has detached their swapchains and the queue has drained.
            let submission = old_queue.submit([]);
            crate::session::native_backend_tests::gpu_pool::wait_for_submission(
                &old_device,
                submission,
                TIMEOUT,
            );
            old_device.destroy();
            events.exit();
        }

        fn window_event(&mut self, _: &dyn ActiveEventLoop, _: WindowId, _: WindowEvent) {}
    }

    let mut builder = EventLoop::builder();
    builder.with_any_thread(true);
    let mut events = builder.build().unwrap();
    let (proxy, _receiver) = HostEventProxy::channel(events.create_proxy());
    let mut smoke = Smoke(Some(proxy));
    events
        .run_on_demand_ext()
        .unwrap()
        .run_app_on_demand(&mut smoke)
        .unwrap();
    assert!(smoke.0.is_none());
}

#[test]
fn injected_device_keeps_its_callbacks_and_destruction_is_quiet() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let Some(config) = shared_device() else {
        return;
    };
    let errors = Arc::clone(&config.errors);
    let woke = Arc::new(AtomicBool::new(false));
    let woke_flag = Arc::clone(&woke);
    let _wake = errors.attach(Arc::new(move |_, _, _| {
        woke_flag.store(true, Ordering::Release);
    }));
    let observer = Arc::clone(&errors);
    let device = config.device.clone();
    let (tx, rx) = mpsc::channel();
    device.set_device_lost_callback(move |reason, message| {
        observer.report_loss(reason, &message);
        let _ = tx.send(reason);
    });
    let mut session = hosted(config).unwrap();
    session.ensure_gpu(None).unwrap();
    device.destroy();
    let _ = device.poll(wgpu::PollType::Poll);
    assert_eq!(
        rx.recv_timeout(TIMEOUT).unwrap(),
        wgpu::DeviceLostReason::Destroyed
    );
    let mut driver = driver(session, Engine::default());
    driver.recover_gpu(Instant::now()).unwrap();
    assert!(driver.gpu_recovery.deadline().is_none());
    assert_eq!(driver.app.purged, 0);
    assert!(
        driver
            .session
            .rendering
            .gpu
            .as_ref()
            .unwrap()
            .errors
            .if_live(|| ())
            .is_none()
    );
    assert!(errors.is_destroyed());
    assert!(errors.latest().is_none());
    assert!(!woke.load(Ordering::Acquire));
}

#[test]
fn dropping_shared_gpu_contexts_only_unsubscribes_their_own_wake() {
    let Some(config) = shared_device() else {
        return;
    };
    let observer = Arc::clone(&config.errors);
    let (send, received) = mpsc::channel();
    let context = |id| {
        let mut context = SharedGpuContext::from_shared(&config).unwrap().unwrap();
        let send = send.clone();
        context.set_error_wake(Arc::new(move |_, message, lost| {
            send.send((id, message, lost)).unwrap()
        }));
        context
    };
    let first = context(1);
    let second = context(2);
    observer.report_error("both");
    assert_eq!(
        received.try_iter().map(|event| event.0).collect::<Vec<_>>(),
        [1, 2]
    );
    drop(first);
    let third = context(3);
    observer.report_error("live pair");
    assert_eq!(
        received.try_iter().map(|event| event.0).collect::<Vec<_>>(),
        [2, 3]
    );
    drop(third);
    observer.report_loss(wgpu::DeviceLostReason::Unknown, "terminal");
    let (id, message, lost) = received.try_recv().unwrap();
    assert_eq!(id, 2);
    assert!(lost && message.ends_with("terminal"));
    assert!(received.try_recv().is_err());
    drop(second);
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
#[test]
fn host_and_app_can_replace_device_wakes_independently() {
    use winit::event_loop::EventLoop;
    #[cfg(target_os = "windows")]
    use winit::platform::windows::EventLoopBuilderExtWindows;
    #[cfg(target_os = "linux")]
    use winit::platform::x11::EventLoopBuilderExtX11;

    let mut builder = EventLoop::builder();
    builder.with_any_thread(true);
    let Ok(events) = builder.build() else {
        eprintln!("Device wake routing test requires a native event loop");
        return;
    };
    let Some(config) = shared_device() else {
        return;
    };
    let errors = Arc::clone(&config.errors);
    let mut replacement = SharedGpuContext::from_shared(&config).unwrap().unwrap();
    let (proxy, host_rx) = HostEventProxy::channel(events.create_proxy());
    let (send, app_rx) = mpsc::channel();
    let app_wake = |id| {
        let send = send.clone();
        Arc::new(move |_: Arc<DeviceErrorState>, error: Arc<str>, _: bool| {
            send.send((id, error)).unwrap();
        })
    };
    let mut session = hosted(config).unwrap();
    session.proxy = Some(proxy);
    session.ensure_gpu(None).unwrap();
    let gpu = session.rendering.gpu.as_mut().unwrap();
    gpu.set_error_wake(app_wake(1));
    gpu.set_error_wake(app_wake(2));
    let assert_host_event = |expected| {
        let HostEvent::GpuError {
            device,
            error,
            lost,
        } = host_rx.try_recv().unwrap()
        else {
            panic!("missing GPU error");
        };
        assert!(Arc::ptr_eq(&device, &errors));
        assert!(!lost);
        assert_eq!(&*error, expected);
        assert!(host_rx.try_recv().is_err());
    };
    errors.report_error("app replaced its wake");
    assert_host_event("app replaced its wake");
    assert_eq!(
        app_rx.try_iter().collect::<Vec<_>>(),
        [(2, "app replaced its wake".into())]
    );

    replacement.set_error_wake(app_wake(3));
    session.install_gpu(replacement);
    errors.report_error("host replaced its wake");
    assert_host_event("host replaced its wake");
    assert_eq!(
        app_rx.try_iter().collect::<Vec<_>>(),
        [(3, "host replaced its wake".into())]
    );

    let gpu = session.rendering.gpu.take().unwrap();
    drop(session);
    errors.report_error("only app remains");
    assert!(host_rx.try_recv().is_err());
    assert_eq!(
        app_rx.try_iter().collect::<Vec<_>>(),
        [(3, "only app remains".into())]
    );
    drop(gpu);
    errors.report_error("both retired");
    assert!(app_rx.try_recv().is_err());
}

#[test]
fn shared_device_rejects_limits_the_current_device_did_not_enable() {
    let Some(mut config) = shared_device() else {
        return;
    };
    config.required_limits.max_texture_dimension_2d =
        config.device.limits().max_texture_dimension_2d + 1;
    assert!(
        matches!(hosted(config), Err(HostError::Gpu(message)) if message.contains("required features and limits"))
    );
}
