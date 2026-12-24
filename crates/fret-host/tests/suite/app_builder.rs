use dockspace::{DockLayout, ItemKeyMap};
use fret_core::{NodeKind, NodeStyle, UiTree, text::TextLayoutCache};
use fret_host::{
    AppHost, HostBackend, HostConfig, SurfaceId,
    session::{DockMetrics, HostedSurface},
};
#[cfg(not(feature = "backend-wgpu"))]
use fret_host::{HostApp, HostError, HostSession};

#[test]
fn workbench_builder_keeps_pane_keys_prepared_text_and_initial_uploads() {
    let pane = || {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        Box::new(HostedSurface::new(
            tree,
            Default::default(),
            Default::default(),
            root,
        ))
    };
    let mut config = HostConfig::new("Workbench", 960, 600);
    config.backend = HostBackend::Cpu;
    let console = SurfaceId(2);
    let mut keys = ItemKeyMap::new();
    let scene_item = keys.ensure_item("scene");
    let console_item = keys.ensure_item("console");
    let layout = DockLayout::single(dockspace::DockNode::tabs([scene_item, console_item]));
    let text = TextLayoutCache::new();
    let font_scope = text.font_scope();

    let mut host = AppHost::new(config, pane())
        .with_dockspace_document(
            layout,
            keys,
            [(scene_item, SurfaceId::ROOT), (console_item, console)],
        )
        .with_dock_chrome(None, DockMetrics::default())
        .with_tab(console, pane(), fret_core::behaviors::KeepLifecycle::Keep)
        .with_text_cache(text)
        .with_textures(|textures| {
            textures.upload_rgba8(fret_render::TextureId(1), 1, 1, &[255; 4])?;
            Ok(())
        })
        .into_session()
        .unwrap();

    assert!(host.surface_mut(console).is_some());
    let snapshot = String::from_utf8(host.snapshot_workspace().unwrap()).unwrap();
    assert!(snapshot.contains("\"scene\"") && snapshot.contains("\"console\""));
    assert_eq!(host.text_cache_mut().font_scope(), font_scope);
    assert_eq!(host.textures().revision(), 1);
}

#[cfg(not(feature = "backend-wgpu"))]
fn primary() -> HostedSurface {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    HostedSurface::new(tree, Default::default(), Default::default(), root)
}

#[cfg(not(feature = "backend-wgpu"))]
#[test]
fn explicit_gpu_without_the_feature_fails_before_starting_the_event_loop() {
    struct App;
    impl HostApp for App {}

    let mut config = HostConfig::default();
    config.backend = HostBackend::Wgpu;
    assert!(matches!(
        HostSession::new(config, primary()).run(App),
        Err(HostError::GpuBackendDisabled)
    ));
}

#[test]
fn host_backend_defaults_to_auto() {
    assert_eq!(HostBackend::default(), HostBackend::Auto);
    assert_eq!(HostConfig::default().backend, HostBackend::Auto);
}

#[cfg(not(any(feature = "backend-cpu", feature = "backend-wgpu")))]
#[test]
fn auto_without_any_backends_fails_before_starting_the_event_loop() {
    struct App;
    impl HostApp for App {}

    assert!(matches!(
        HostSession::new(HostConfig::default(), primary()).run(App),
        Err(HostError::BackendUnavailable)
    ));
}
