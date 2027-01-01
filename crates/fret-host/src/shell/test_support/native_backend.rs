#![cfg(feature = "backend-wgpu")]

use fret_core::{NodeKind, NodeStyle};

use super::*;

#[path = "gpu_pool.rs"]
pub(super) mod gpu_pool;

pub(super) static GPU: gpu_pool::GpuPool = gpu_pool::GpuPool::new(Default::default);

fn primary() -> HostedSurface {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    HostedSurface::new(tree, Default::default(), Default::default(), root)
}

#[test]
fn explicit_cpu_starts_without_a_gpu_instance() {
    let config = HostConfig {
        backend: HostBackend::Cpu,
        ..HostConfig::default()
    };
    let mut host = HostSession::new(config, primary());
    host.ensure_gpu(None).unwrap();
    assert!(host.rendering.instance.is_none());
    assert!(host.rendering.gpu.is_none());
    assert!(host.lost_gpu().is_none());

    #[cfg(not(feature = "backend-cpu"))]
    {
        struct App;
        impl HostApp for App {}
        assert!(matches!(host.run(App), Err(HostError::CpuBackendDisabled)));
    }
}

#[test]
fn owned_startup_can_be_cancelled_before_surface_creation() {
    let mut session = HostSession::with_instance(
        HostConfig::default(),
        primary(),
        FontPolicy::BundledOnly,
        None,
        GpuOwnership::default(),
    );
    assert!(session.gpu_warmup.is_some());
    assert!(session.rendering.instance.is_none());
    session.receive_instance().unwrap();
    assert!(session.rendering.instance.is_some());
    assert!(session.rendering.gpu.is_none());
    session.release_gpu(false);
    assert!(session.gpu_warmup.is_none());
    session.ensure_gpu(None).unwrap();
    assert!(session.rendering.instance.is_none());
    assert!(session.rendering.gpu.is_none());
}

#[test]
fn hardware_preference_applies_to_owned_gpu_in_auto_mode() {
    let config = HostConfig::default();
    let owned = HostSession::with_instance(
        config.clone(),
        primary(),
        FontPolicy::BundledOnly,
        None,
        GpuOwnership::Owned(Default::default()),
    );
    assert_eq!(owned.prefers_hardware_gpu(), cfg!(feature = "backend-cpu"));

    let shared = HostSession::with_instance(
        config,
        primary(),
        FontPolicy::BundledOnly,
        None,
        GpuOwnership::External {
            requirements: Default::default(),
            startup: None,
        },
    );
    assert!(shared.gpu_warmup.is_none());
    assert!(!shared.prefers_hardware_gpu());
}
