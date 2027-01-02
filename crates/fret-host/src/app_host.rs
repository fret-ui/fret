use std::fmt;

use dockspace::{DockLayout, ItemId, ItemKeyMap};
use fret_base::BaseRuntime;
use fret_core::{UiAction, UiTree, text::TextLayoutCache};
use fret_data::{
    DataStore, PathId, StackPath, UiValue,
    frame::PublishedAction,
    settle::{PathStep, SettleBackend, TargetSlot, WriteReceipt, WriteRejection},
};

use crate::session::{DockChromeTheme, DockMetrics, HostedSurface};
use crate::{
    ClipboardService, FontPolicy, HostApp, HostCommand, HostConfig, HostError, HostSession,
    LiveMount, PresentGear, SurfaceId, TextureUploadError, TextureUploads,
};
#[cfg(feature = "backend-wgpu")]
use crate::{RenderSlotContext, RenderSlots};

/// App services available while handling a published action.
pub struct ActionContext<'a> {
    /// Identity of the surface being updated.
    pub surface: SurfaceId,
    /// Mutable UI state for that surface.
    pub ui: &'a mut HostedSurface,
    textures: &'a mut TextureUploads,
    clipboard: &'a mut ClipboardService,
    text: &'a mut TextLayoutCache,
    commands: &'a mut Vec<HostCommand>,
}

/// Disjoint borrows of the services available to an action handler.
#[derive(Debug)]
#[non_exhaustive]
pub struct ActionContextParts<'a> {
    /// UI state receiving the action.
    pub ui: &'a mut HostedSurface,
    /// Session text layout cache.
    pub text: &'a mut TextLayoutCache,
    /// Clipboard shared across session windows.
    pub clipboard: &'a mut ClipboardService,
    /// Texture updates to submit for presentation.
    pub textures: &'a mut TextureUploads,
    /// Commands deferred until action delivery completes.
    pub commands: ActionCommands<'a>,
}

/// Appends commands to be executed after action delivery.
#[derive(Debug)]
pub struct ActionCommands<'a>(&'a mut Vec<HostCommand>);

impl ActionCommands<'_> {
    /// Queue a host command for event-loop delivery.
    pub fn push(&mut self, command: HostCommand) {
        self.0.push(command);
    }
}

impl fmt::Debug for ActionContext<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ActionContext")
            .field("surface", &self.surface)
            .finish_non_exhaustive()
    }
}

impl<'a> ActionContext<'a> {
    pub(crate) fn new(
        surface: SurfaceId,
        ui: &'a mut HostedSurface,
        textures: &'a mut TextureUploads,
        clipboard: &'a mut ClipboardService,
        text: &'a mut TextLayoutCache,
        commands: &'a mut Vec<HostCommand>,
    ) -> Self {
        Self {
            surface,
            ui,
            textures,
            clipboard,
            text,
            commands,
        }
    }

    /// Updates shared pixel resources before the next presentation.
    pub fn textures(&mut self) -> &mut TextureUploads {
        self.textures
    }

    /// Borrows the session clipboard used for input routing and native copy/paste.
    pub fn clipboard(&mut self) -> &mut ClipboardService {
        self.clipboard
    }

    /// Borrows the session text cache shared by all panes.
    pub fn text(&mut self) -> &mut TextLayoutCache {
        self.text
    }

    /// Borrows the surface and session services together for the current action.
    pub fn parts_mut(&mut self) -> ActionContextParts<'_> {
        let Self {
            surface: _,
            ui,
            text,
            clipboard,
            textures,
            commands,
        } = self;
        ActionContextParts {
            ui,
            text,
            clipboard,
            textures,
            commands: ActionCommands(commands),
        }
    }

    /// Submit a window or surface operation to the host.
    pub fn command(&mut self, command: HostCommand) {
        self.commands.push(command);
    }
}

pub(crate) type ActionHandler = Box<dyn FnMut(&mut ActionContext<'_>, &PublishedAction)>;

impl SettleBackend for ActionContext<'_> {
    fn mounted_entry_name(&self) -> Option<&str> {
        self.ui.mounted_entry_name()
    }
    fn resolve_published_write(&self, published: &PublishedAction) -> Option<UiAction> {
        self.ui.resolve_published_write(published)
    }
    fn resolve_write_lens(&self, path: PathId) -> Option<(PathId, StackPath)> {
        self.ui.resolve_write_lens(path)
    }
    fn resolve_cancel_lens(&self, path: PathId) -> Option<(PathId, StackPath)> {
        self.ui.resolve_cancel_lens(path)
    }
    fn expected_host_schema_hash(&self) -> Option<[u8; 16]> {
        self.ui.expected_host_schema_hash()
    }

    fn write_subpath(
        &mut self,
        slot: TargetSlot,
        steps: &[PathStep],
        value: UiValue,
    ) -> Result<u64, WriteRejection> {
        self.ui.write_subpath(slot, steps, value)
    }

    fn read_subpath(&self, slot: TargetSlot, steps: &[PathStep]) -> Option<UiValue> {
        self.ui.read_subpath(slot, steps)
    }

    fn acknowledge_port(&mut self, action: &UiAction, outcome: WriteReceipt) {
        self.ui.acknowledge_port(action, outcome);
    }
}
type TextureSetup = Box<dyn FnOnce(&mut TextureUploads) -> Result<(), TextureUploadError>>;

enum DockSetup {
    Layout(DockLayout),
    Document {
        layout: DockLayout,
        keys: ItemKeyMap,
        panes: Vec<(ItemId, SurfaceId)>,
    },
}

/// Entry point for a standalone Fret application.
///
/// ```no_run
/// use fret_core::{NodeKind, NodeStyle, UiTree};
/// use fret_host::{AppHost, FontPolicy, HostConfig, PresentGear, session::HostedSurface};
///
/// # fn run() -> Result<(), fret_host::HostError> {
/// let mut tree = UiTree::new();
/// let root = tree.spawn(NodeKind::Box, NodeStyle::default());
/// let ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
/// AppHost::new(HostConfig::new("Workbench", 960, 600), ui)
///     .with_fonts(FontPolicy::SystemFallback)
///     .with_present_gear(PresentGear::ReactiveDemand)
///     .on_action(|ctx, _| {
///         let _ = ctx.textures().upload_rgba8(fret_render::TextureId(1), 1, 1, &[255; 4]);
///     })
///     .run(())
/// # }
/// ```
pub struct AppHost {
    #[cfg(feature = "external-driver")]
    external_driver: Option<crate::automation::ExternalDriverConfig>,
    config: HostConfig,
    primary: Box<HostedSurface>,
    #[cfg(feature = "backend-wgpu")]
    gpu: Option<crate::session::SharedGpuConfig>,
    dock: Option<DockSetup>,
    dock_chrome: Option<(Option<DockChromeTheme>, DockMetrics)>,
    tabs: Vec<(
        SurfaceId,
        Box<HostedSurface>,
        fret_core::behaviors::KeepLifecycle,
    )>,
    fonts: FontPolicy,
    text: Option<Box<TextLayoutCache>>,
    texture_setup: Option<TextureSetup>,
    driver: crate::HostSessionDriver,
    on_action: Option<ActionHandler>,
    profiler: Option<Box<dyn fret_render::ProfilerSink>>,
    builtin_materials: bool,
    liquid_glass_backdrop: crate::liquid_glass::LiquidGlassBackdropConfig,
    #[cfg(feature = "backend-wgpu")]
    slots: RenderSlots,
}

impl fmt::Debug for AppHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppHost")
            .field("config", &self.config)
            .field("fonts", &self.fonts)
            .field("driver", &self.driver)
            .finish_non_exhaustive()
    }
}

impl AppHost {
    /// Creates a primary surface from a source or bundle mount.
    ///
    /// The mount supplies the root and participates in the default frame flush with
    /// any other mounts returned by HostApp's frame mount group. Override
    /// [HostApp::flush_live_mounts] to consume changes in external controllers.
    pub fn with_mount<E>(
        config: HostConfig,
        mount: impl FnOnce((&mut UiTree, &mut DataStore, &mut BaseRuntime)) -> Result<LiveMount, E>,
    ) -> Result<Self, E> {
        let (mut tree, mut store, mut controls) =
            (UiTree::new(), DataStore::new(), BaseRuntime::default());
        let mount = mount((&mut tree, &mut store, &mut controls))?;
        Ok(Self::new(
            config,
            HostedSurface::from_live_mount(tree, store, controls, mount),
        ))
    }

    /// Configure a native session around the primary surface.
    pub fn new(config: HostConfig, primary: impl Into<Box<HostedSurface>>) -> Self {
        Self {
            #[cfg(feature = "external-driver")]
            external_driver: None,
            config,
            primary: primary.into(),
            #[cfg(feature = "backend-wgpu")]
            gpu: None,
            dock: None,
            dock_chrome: None,
            tabs: Vec::new(),
            fonts: FontPolicy::default(),
            text: None,
            texture_setup: None,
            driver: Default::default(),
            on_action: None,
            profiler: None,
            builtin_materials: false,
            liquid_glass_backdrop: crate::liquid_glass::LiquidGlassBackdropConfig::default(),
            #[cfg(feature = "backend-wgpu")]
            slots: RenderSlots::default(),
        }
    }

    /// Enables or disables automatic registration of Fret's built-in GPU materials (such as
    /// `@fret/liquid-glass`) against each window's active composition target, including clean
    /// re-registration after GPU device recovery.
    pub fn with_builtin_materials(mut self, enabled: bool) -> Self {
        self.builtin_materials = enabled;
        self
    }

    /// Returns whether built-in material auto-registration is enabled on this host builder.
    #[must_use]
    pub const fn builtin_materials(&self) -> bool {
        self.builtin_materials
    }

    /// Overrides the backdrop capture settings used when [`Self::with_builtin_materials`] is
    /// enabled, and enables built-in material auto-registration.
    pub fn with_liquid_glass_backdrop(
        mut self,
        config: crate::liquid_glass::LiquidGlassBackdropConfig,
    ) -> Self {
        self.builtin_materials = true;
        self.liquid_glass_backdrop = config;
        self
    }

    /// Use an application-owned GPU for presentation.
    #[cfg(feature = "backend-wgpu")]
    pub fn with_gpu(mut self, gpu: crate::session::SharedGpuConfig) -> Self {
        self.gpu = Some(gpu);
        self
    }

    /// Install the initial pane layout.
    pub fn with_dockspace(mut self, layout: DockLayout) -> Self {
        self.dock = Some(DockSetup::Layout(layout));
        self
    }

    /// Installs a dockspace with stable external pane keys for workspace snapshots.
    /// Bindings may refer to panes registered with [`Self::with_tab`].
    pub fn with_dockspace_document(
        mut self,
        layout: DockLayout,
        keys: ItemKeyMap,
        panes: impl IntoIterator<Item = (ItemId, SurfaceId)>,
    ) -> Self {
        self.dock = Some(DockSetup::Document {
            layout,
            keys,
            panes: panes.into_iter().collect(),
        });
        self
    }

    /// Configures metrics and an optional palette for the dockspace. `None` uses the native theme.
    pub fn with_dock_chrome(
        mut self,
        theme: Option<DockChromeTheme>,
        metrics: DockMetrics,
    ) -> Self {
        self.dock_chrome = Some((theme, metrics));
        self
    }

    /// Register a surface as a dock tab.
    pub fn with_tab(
        mut self,
        id: SurfaceId,
        ui: impl Into<Box<HostedSurface>>,
        lifecycle: fret_core::behaviors::KeepLifecycle,
    ) -> Self {
        self.tabs.push((id, ui.into(), lifecycle));
        self
    }

    /// Select fonts for session text layout.
    pub fn with_fonts(mut self, policy: FontPolicy) -> Self {
        self.fonts = policy;
        self
    }

    /// Installs the text cache already used to mount or lay out the application's surfaces.
    /// The supplied cache sets the initial fonts in place of [`Self::with_fonts`].
    pub fn with_text_cache(mut self, text: impl Into<Box<TextLayoutCache>>) -> Self {
        self.text = Some(text.into());
        self
    }

    /// Initializes the session's retained textures before the first frame.
    pub fn with_textures(
        mut self,
        setup: impl FnOnce(&mut TextureUploads) -> Result<(), TextureUploadError> + 'static,
    ) -> Self {
        self.texture_setup = Some(Box::new(setup));
        self
    }

    /// Set the default presentation cadence.
    pub fn with_present_gear(mut self, gear: PresentGear) -> Self {
        self.driver.set_present_gear(gear);
        self
    }

    /// Override presentation cadence for one surface.
    pub fn with_surface_gear(mut self, surface: SurfaceId, gear: PresentGear) -> Self {
        self.driver.set_surface_gear(surface, gear);
        self
    }

    /// Enable bounded presentation history.
    pub fn with_blackbox(mut self) -> Self {
        self.driver.enable_blackbox();
        self
    }

    /// Binds a GPU draw to a retained slot with the ID returned by [`crate::render_slot_id`].
    #[cfg(feature = "backend-wgpu")]
    pub fn bind_render_slot(
        mut self,
        name: &str,
        render: impl for<'pass> FnMut(RenderSlotContext<'_>, &mut wgpu::RenderPass<'pass>) + 'static,
    ) -> Self {
        self.slots.bind(name, render);
        self
    }

    /// Sends a named slot's placement to [`HostApp::compositor_layers`].
    #[cfg(feature = "backend-wgpu")]
    pub fn bind_compositor_plane(mut self, name: &str) -> Self {
        self.slots
            .bind_compositor_plane(crate::render_slot_id(name));
        self
    }

    /// Installs a frame profiler sink on the session.
    pub fn with_profiler(mut self, profiler: impl fret_render::ProfilerSink + 'static) -> Self {
        self.profiler = Some(Box::new(profiler));
        self
    }

    /// Handles published actions left after `HostApp::on_actions` claims its batch items.
    pub fn on_action(
        mut self,
        handle: impl FnMut(&mut ActionContext<'_>, &PublishedAction) + 'static,
    ) -> Self {
        self.on_action = Some(Box::new(handle));
        self
    }

    /// Runs with an application-provided model, or `()` for a closure-only application.
    pub fn run(self, app: impl HostApp + 'static) -> Result<(), HostError> {
        self.into_session()?.run(app)
    }

    /// Enable the configured external driver endpoint.
    #[cfg(feature = "external-driver")]
    pub fn with_external_driver(mut self, config: crate::automation::ExternalDriverConfig) -> Self {
        self.external_driver = Some(config);
        self
    }

    /// Build the session without starting its event loop.
    ///
    /// Preserves all configured session options including built-in GPU materials
    /// (`@fret/liquid-glass`), backdrop parameters, and any installed profiler sink.
    pub fn into_session(self) -> Result<HostSession, HostError> {
        let Self {
            #[cfg(feature = "external-driver")]
            external_driver,
            config,
            primary,
            dock,
            dock_chrome,
            tabs,
            fonts,
            text,
            texture_setup,
            driver,
            on_action,
            profiler,
            builtin_materials,
            liquid_glass_backdrop,
            #[cfg(feature = "backend-wgpu")]
            gpu,
            #[cfg(feature = "backend-wgpu")]
            slots,
        } = self;
        let mut shell = HostSession::from_app(
            config,
            primary,
            fonts,
            text,
            #[cfg(feature = "backend-wgpu")]
            gpu,
        )?;
        #[cfg(feature = "external-driver")]
        shell.configure_external_driver(external_driver)?;
        for (id, ui, lifecycle) in tabs {
            if !shell.add_tab(id, ui, lifecycle) {
                return Err(HostError::Dock);
            }
        }
        match dock {
            Some(DockSetup::Layout(layout)) => shell.set_dockspace(layout)?,
            Some(DockSetup::Document {
                layout,
                keys,
                panes,
            }) => shell.set_dockspace_document(layout, keys, panes)?,
            None => {}
        };
        if let Some((theme, metrics)) = dock_chrome {
            shell.set_dock_chrome(theme, metrics)?;
        }
        if let Some(setup) = texture_setup {
            setup(shell.textures())?;
        }
        if let Some(profiler) = profiler {
            shell.set_profiler(Some(profiler));
        }
        shell.install_app_hooks(
            driver,
            on_action,
            builtin_materials.then_some(liquid_glass_backdrop),
            #[cfg(feature = "backend-wgpu")]
            slots,
        );
        Ok(shell)
    }
}

/// [`HostApp`] adapter that automatically registers Fret's built-in declarative GPU materials
/// (`@fret/liquid-glass`) against each surface's active composition target and re-registers
/// cleanly after GPU device recovery.
#[derive(Debug)]
pub struct BuiltinMaterialsHostApp<A> {
    inner: A,
    #[cfg(feature = "backend-wgpu")]
    liquid_glass: crate::liquid_glass::LiquidGlassTargetBinding,
}

impl<A> BuiltinMaterialsHostApp<A> {
    /// Wraps `inner` with Fret's default built-in material registration settings.
    pub fn new(inner: A) -> Self {
        Self::with_liquid_glass_backdrop(
            inner,
            crate::liquid_glass::LiquidGlassBackdropConfig::default(),
        )
    }

    /// Wraps `inner` with an explicit [`crate::liquid_glass::LiquidGlassBackdropConfig`].
    pub fn with_liquid_glass_backdrop(
        inner: A,
        config: crate::liquid_glass::LiquidGlassBackdropConfig,
    ) -> Self {
        #[cfg(not(feature = "backend-wgpu"))]
        let _ = config;
        Self {
            inner,
            #[cfg(feature = "backend-wgpu")]
            liquid_glass: crate::liquid_glass::LiquidGlassTargetBinding::new(config),
        }
    }

    /// Borrows the wrapped application state.
    pub const fn inner(&self) -> &A {
        &self.inner
    }

    /// Mutably borrows the wrapped application state.
    pub fn inner_mut(&mut self) -> &mut A {
        &mut self.inner
    }

    /// Unwraps and returns the inner application state.
    pub fn into_inner(self) -> A {
        self.inner
    }

    /// Returns the currently registered `@fret/liquid-glass` [`fret_render::MaterialId`], if any.
    #[cfg(feature = "backend-wgpu")]
    pub const fn liquid_glass_material_id(&self) -> Option<fret_render::MaterialId> {
        self.liquid_glass.material_id()
    }
}

impl<A: HostApp> HostApp for BuiltinMaterialsHostApp<A> {
    fn on_window_moved(&mut self, id: crate::HostWindowId, position: [i32; 2], scale: f32) {
        self.inner.on_window_moved(id, position, scale);
    }

    fn popout_titlebar(&self, surface: SurfaceId) -> Option<crate::PopoutTitlebar> {
        self.inner.popout_titlebar(surface)
    }

    fn layout_popout_titlebar(
        &self,
        surface: SurfaceId,
        ui: &HostedSurface,
        coordinates: crate::session::SurfaceCoordinates,
    ) -> Option<crate::PopoutTitlebar> {
        self.inner.layout_popout_titlebar(surface, ui, coordinates)
    }

    #[cfg(target_os = "windows")]
    fn install_popout_hit_test(
        &mut self,
        id: crate::HostWindowId,
        window: &dyn winit::window::Window,
        titlebar: crate::LivePopoutTitlebar,
    ) -> Result<Option<crate::PopoutHitTestRegistration>, String> {
        self.inner.install_popout_hit_test(id, window, titlebar)
    }

    #[cfg(feature = "external-driver")]
    fn external_driver_ready(
        &mut self,
        report: &crate::automation::ExternalDriverReport,
    ) -> Result<(), crate::automation::ExternalDriverError> {
        self.inner.external_driver_ready(report)
    }

    fn install_platform_services(&mut self, services: crate::services::PlatformServices) {
        self.inner.install_platform_services(services);
    }

    fn refresh_native_menu(&mut self, surface: SurfaceId, ui: &mut HostedSurface) {
        self.inner.refresh_native_menu(surface, ui);
    }

    fn on_native_menu(&mut self, surface: SurfaceId, ui: &mut HostedSurface) {
        self.inner.on_native_menu(surface, ui);
    }

    fn dock_environment(&mut self, preferences: &crate::HostEnvironment) {
        self.inner.dock_environment(preferences);
    }

    fn dock_metrics(&self) -> Option<DockMetrics> {
        self.inner.dock_metrics()
    }

    fn pane_scheduling(&self, surface: SurfaceId) -> crate::PaneScheduling {
        self.inner.pane_scheduling(surface)
    }

    fn pane_has_pending_work(&self, surface: SurfaceId) -> bool {
        self.inner.pane_has_pending_work(surface)
    }

    fn pane_sizing(&self, surface: SurfaceId) -> Option<dockspace::PaneSizing> {
        self.inner.pane_sizing(surface)
    }

    fn wants_workspace_snapshot(&mut self, durable_version: u64) -> bool {
        self.inner.wants_workspace_snapshot(durable_version)
    }

    fn on_dock_header_action(
        &mut self,
        group: crate::session::DockNodeId,
        action: crate::session::HeaderActionId,
    ) {
        self.inner.on_dock_header_action(group, action);
    }

    fn dock_chrome_theme(&self) -> Option<DockChromeTheme> {
        self.inner.dock_chrome_theme()
    }

    fn frame_mounts(
        &mut self,
        id: SurfaceId,
    ) -> impl Iterator<Item = &mut fret_data::runtime::MountedBundle> {
        self.inner.frame_mounts(id)
    }

    fn flush_surface_mounts(
        &mut self,
        id: SurfaceId,
        runtime: &mut crate::UiSurfaceRuntime<'_>,
    ) -> Result<(), fret_data::BlueprintError> {
        self.inner.flush_surface_mounts(id, runtime)
    }

    fn flush_live_mounts(
        &mut self,
        id: SurfaceId,
        runtime: &mut crate::UiSurfaceRuntime<'_>,
        mount: &mut LiveMount,
    ) -> Result<(), fret_data::BlueprintError> {
        self.inner.flush_live_mounts(id, runtime, mount)
    }

    fn after_source_flush(
        &mut self,
        id: SurfaceId,
        runtime: &mut crate::UiSurfaceRuntime<'_>,
        mount: &mut fret_data::runtime::MountedBundle,
    ) -> Result<(), fret_data::BlueprintError> {
        self.inner.after_source_flush(id, runtime, mount)
    }

    fn on_popup_opened(&mut self, surface: SurfaceId, opening: crate::session::PopupOpening) {
        self.inner.on_popup_opened(surface, opening);
    }

    fn prepare_surface(&mut self, id: SurfaceId, ui: &mut HostedSurface) {
        self.inner.prepare_surface(id, ui);
    }

    fn on_surface_destroyed(&mut self, id: SurfaceId, ui: &mut HostedSurface) {
        self.inner.on_surface_destroyed(id, ui);
    }

    fn paint_overlays<'a>(&'a mut self, id: SurfaceId, mux: &mut crate::PaintOverlayMux<'a>) {
        self.inner.paint_overlays(id, mux);
    }

    fn paint_overlay(&mut self, id: SurfaceId) -> Option<&mut dyn fret_core::paint::PaintOverlay> {
        self.inner.paint_overlay(id)
    }

    fn cursor_resolver(&self, id: SurfaceId) -> Option<&fret_core::CursorResolver<'_>> {
        self.inner.cursor_resolver(id)
    }

    fn publish_virtual_viewports(
        &mut self,
        id: SurfaceId,
        ui: &HostedSurface,
        bridge: &mut fret_a11y::Accessibility,
    ) {
        self.inner.publish_virtual_viewports(id, ui, bridge);
    }

    fn reveal_virtual_item(
        &mut self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        reveal: fret_a11y::VirtualReveal,
        key: &str,
    ) -> bool {
        self.inner.reveal_virtual_item(id, ui, reveal, key)
    }

    fn sync_custom_ime(
        &mut self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        text: &mut TextLayoutCache,
    ) {
        self.inner.sync_custom_ime(id, ui, text);
    }

    fn publish_custom_text_a11y(
        &mut self,
        id: SurfaceId,
        ui: &HostedSurface,
        text: &mut TextLayoutCache,
        bridge: &mut fret_a11y::Accessibility,
    ) {
        self.inner.publish_custom_text_a11y(id, ui, text, bridge);
    }

    fn custom_text_action(
        &mut self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        node: fret_core::NodeId,
        action: fret_core::text::TextA11yAction,
    ) -> bool {
        self.inner.custom_text_action(id, ui, node, action)
    }

    fn reveal_custom_text(
        &mut self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        node: fret_core::NodeId,
    ) -> bool {
        self.inner.reveal_custom_text(id, ui, node)
    }

    fn custom_text_input(
        &mut self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        node: fret_core::NodeId,
        request: fret_core::text::TextInputRequest,
    ) -> Result<fret_core::text::TextInputOutcome, fret_core::text::TextInputError> {
        self.inner.custom_text_input(id, ui, node, request)
    }

    fn measure(
        &mut self,
        surface: SurfaceId,
        node: fret_core::NodeId,
        kind: &fret_core::NodeKind,
        style: fret_core::text::ResolvedTextStyle<'_>,
        known: fret_core::layout::Size<Option<f32>>,
        available: fret_core::layout::Size<fret_core::layout::AvailableSpace>,
    ) -> fret_core::layout::Size<f32> {
        self.inner
            .measure(surface, node, kind, style, known, available)
    }

    fn ready(&mut self, proxy: crate::HostEventProxy) {
        self.inner.ready(proxy);
    }

    #[cfg(feature = "backend-wgpu")]
    fn purge_gpu_resources(&mut self) {
        self.liquid_glass.reset();
        self.inner.purge_gpu_resources();
    }

    #[cfg(feature = "backend-wgpu")]
    fn recover_shared_gpu(
        &mut self,
        lost: &crate::DeviceErrorState,
    ) -> Option<crate::SharedGpuConfig> {
        self.inner.recover_shared_gpu(lost)
    }

    #[cfg(feature = "backend-wgpu")]
    fn on_gpu_recovered(&mut self, gpu: &mut crate::SharedGpuContext) {
        self.liquid_glass.reset();
        self.inner.on_gpu_recovered(gpu);
    }

    fn intercept_input(
        &mut self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        event: &fret_core::InputEvent,
    ) -> bool {
        self.inner.intercept_input(id, ui, event)
    }

    fn intercept_input_for_device(
        &mut self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        device: fret_core::InputDeviceId,
        event: &fret_core::InputEvent,
    ) -> bool {
        self.inner.intercept_input_for_device(id, ui, device, event)
    }

    fn handle_semantic_action(
        &mut self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        request: fret_core::semantics::SemanticActionRequest,
    ) -> bool {
        self.inner.handle_semantic_action(id, ui, request)
    }

    #[cfg(feature = "backend-wgpu")]
    fn prepare_gpu_target(
        &mut self,
        id: SurfaceId,
        gpu: &mut crate::SharedGpuContext,
        target: fret_wgpu::PassTargetKey,
    ) {
        let _ = self.liquid_glass.ensure_registered(gpu, target);
        self.inner.prepare_gpu_target(id, gpu, target);
    }

    #[cfg(feature = "backend-wgpu")]
    fn before_frame(
        &mut self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        gpu: &mut crate::SharedGpuContext,
        encoder: &mut wgpu::CommandEncoder,
        input: fret_data::frame::SurfaceFrameInput,
        text: &mut TextLayoutCache,
    ) -> crate::FrameRequests {
        self.inner.before_frame(id, ui, gpu, encoder, input, text)
    }

    #[cfg(feature = "backend-cpu")]
    fn before_cpu_frame(
        &mut self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        cpu: &mut crate::SharedCpuContext,
        input: fret_data::frame::SurfaceFrameInput,
        text: &mut TextLayoutCache,
    ) -> crate::FrameRequests {
        self.inner.before_cpu_frame(id, ui, cpu, input, text)
    }

    fn sim_clock_active(&self, id: SurfaceId) -> bool {
        self.inner.sim_clock_active(id)
    }

    fn blackbox_snapshot(&mut self, frames: &[crate::BlackboxFrame]) {
        self.inner.blackbox_snapshot(frames);
    }

    fn environment(&mut self, id: SurfaceId, preferences: &mut crate::HostEnvironment) {
        self.inner.environment(id, preferences);
    }

    #[cfg(feature = "vello")]
    fn vector_frame(
        &mut self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        frame: crate::session::VectorFrame<'_, '_>,
    ) -> Result<(), HostError> {
        self.inner.vector_frame(id, ui, frame)
    }

    fn on_actions(
        &mut self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        event: Option<&fret_core::InputEvent>,
        response: &mut fret_core::InputResponse,
        clipboard: &mut ClipboardService,
        text: &mut TextLayoutCache,
    ) -> Vec<HostCommand> {
        self.inner
            .on_actions(id, ui, event, response, clipboard, text)
    }

    fn unhandled_action(&mut self, id: SurfaceId, action: UiAction) {
        self.inner.unhandled_action(id, action);
    }

    fn unhandled_published_action(&mut self, id: SurfaceId, action: PublishedAction) {
        self.inner.unhandled_published_action(id, action);
    }

    fn confirm_authored_action(
        &mut self,
        id: SurfaceId,
        event: &fret_core::AuthoredEvent,
        action: fret_core::ActionId,
        prompt: &str,
    ) -> bool {
        self.inner
            .confirm_authored_action(id, event, action, prompt)
    }

    fn accept_dismiss_attempt(
        &mut self,
        id: SurfaceId,
        ui: &HostedSurface,
        attempt: fret_core::behaviors::DismissAttempt,
    ) -> bool {
        self.inner.accept_dismiss_attempt(id, ui, attempt)
    }

    fn on_cues(&mut self, id: SurfaceId, cues: &[fret_core::input::UiCue]) {
        self.inner.on_cues(id, cues);
    }

    #[cfg(feature = "backend-wgpu")]
    fn wants_batch_trace(&self, id: SurfaceId) -> bool {
        self.inner.wants_batch_trace(id)
    }

    #[cfg(feature = "backend-wgpu")]
    fn batch_trace(
        &mut self,
        id: SurfaceId,
        trace: &mut dyn Iterator<Item = fret_wgpu::BatchBreak>,
    ) {
        self.inner.batch_trace(id, trace);
    }

    #[cfg(feature = "backend-wgpu")]
    fn presented(
        &mut self,
        surface: SurfaceId,
        window: crate::HostWindowId,
        stats: fret_wgpu::FrameStats,
    ) -> Vec<HostCommand> {
        self.inner.presented(surface, window, stats)
    }

    #[cfg(feature = "backend-wgpu")]
    fn compositor_layers(
        &mut self,
        window: crate::HostWindowId,
        target: &dyn raw_window_handle::HasWindowHandle,
        placements: &[crate::CompositorLayerPlacement],
    ) {
        self.inner.compositor_layers(window, target, placements);
    }

    #[cfg(feature = "backend-cpu")]
    fn cpu_presented(
        &mut self,
        surface: SurfaceId,
        window: crate::HostWindowId,
        stats: fret_cpu::CpuFrameStats,
    ) -> Vec<HostCommand> {
        self.inner.cpu_presented(surface, window, stats)
    }

    fn on_close(
        &mut self,
        plan: &crate::ClosePlan,
        reason: crate::CloseReason,
    ) -> crate::CloseDecision {
        self.inner.on_close(plan, reason)
    }

    fn dock_presented(
        &mut self,
        window: crate::HostWindowId,
        surface: &crate::session::SolvedSurface,
    ) {
        self.inner.dock_presented(window, surface);
    }

    fn pane_title(&self, surface: SurfaceId) -> Option<&str> {
        self.inner.pane_title(surface)
    }

    fn surface_role(&self, surface: SurfaceId) -> crate::SurfaceRole {
        self.inner.surface_role(surface)
    }

    fn active_document_context(&mut self, document: Option<crate::ActiveDocumentPane>) {
        self.inner.active_document_context(document);
    }

    fn workspace_snapshot(&mut self, json: Vec<u8>) {
        self.inner.workspace_snapshot(json);
    }

    fn restore_tab(&mut self, id: SurfaceId) -> Option<HostedSurface> {
        self.inner.restore_tab(id)
    }

    fn pointer_clearance(
        &mut self,
        id: SurfaceId,
        ui: &HostedSurface,
        point: [f32; 2],
    ) -> crate::session::PointerClearance {
        self.inner.pointer_clearance(id, ui, point)
    }

    fn on_error(&mut self, window: crate::HostWindowId, error: &str) {
        self.inner.on_error(window, error);
    }
}

#[cfg(test)]
mod tests {
    use fret_core::{NodeKind, NodeStyle, UiTree};

    use super::*;

    #[test]
    fn builder_mount_and_peer_publish_together_and_share_committed_deltas() {
        use fret_core::NodeId;
        use fret_data::{
            BlueprintError, HostBindableMount, parse_blueprint,
            patch::{CompiledBundleOptions, CompiledModule},
            runtime::MountedBundle,
            runtime::{BundleMountOptions, FretBundle},
        };

        struct Kit {
            peer: MountedBundle,
            calls: usize,
            after: usize,
            added: Vec<NodeId>,
            removed: Vec<NodeId>,
        }
        impl HostApp for Kit {
            fn frame_mounts(&mut self, _: SurfaceId) -> impl Iterator<Item = &mut MountedBundle> {
                std::iter::once(&mut self.peer)
            }

            fn flush_live_mounts(
                &mut self,
                _: SurfaceId,
                runtime: &mut crate::UiSurfaceRuntime<'_>,
                live: &mut LiveMount,
            ) -> Result<(), BlueprintError> {
                self.calls += 1;
                live.flush_with_mount_deltas(runtime, [&mut self.peer], |_, _, _, delta| {
                    self.added.extend_from_slice(&delta.spawned);
                    self.removed.extend_from_slice(&delta.removed);
                })
            }

            fn after_source_flush(
                &mut self,
                _: SurfaceId,
                _: &mut crate::UiSurfaceRuntime<'_>,
                _: &mut MountedBundle,
            ) -> Result<(), BlueprintError> {
                self.after += 1;
                Ok(())
            }
        }
        const SOURCE: &str = r#"@fret(1)
extern shown: Bool
export component App() { col { if shown { frame &item(w: 20px, h: 12px) } } }
"#;
        enum Kind {
            Source,
            Compiled,
            Direct,
        }
        for kind in [Kind::Source, Kind::Compiled, Kind::Direct] {
            let mut peer = None;
            let mut host = AppHost::with_mount(
                HostConfig::new("App", 320, 200),
                |(tree, store, controls)| {
                    let shown = store.path("shown");
                    assert!(store.set(shown, false.into()));
                    peer = Some(controls.mount(
                        tree,
                        store,
                        parse_blueprint(SOURCE)?,
                        "App",
                        Default::default(),
                    )?);
                    let parts = (tree, store, controls);
                    match kind {
                        Kind::Source => LiveMount::mount_blueprint(
                            parts,
                            parse_blueprint(SOURCE)?,
                            "App",
                            Default::default(),
                        ),
                        Kind::Compiled => {
                            let mut options = CompiledBundleOptions::default();
                            options.bindings.externs.push("shown".into());
                            let module = CompiledModule::from_verified_bundle_with_options(
                                FretBundle::compile_single_module(SOURCE).unwrap(),
                                fret_base::CONTROL_TAGS,
                                options,
                            )?;
                            LiveMount::mount_compiled(parts, &module, "App", Default::default())
                        }
                        Kind::Direct => Ok(LiveMount::mount_bundle(
                            parts,
                            &FretBundle::compile_single_module(SOURCE).unwrap(),
                            "App",
                            BundleMountOptions::default().with_extern_paths(&[shown]),
                        )
                        .unwrap()),
                    }
                },
            )
            .unwrap();
            let ui = &mut host.primary;
            let mut kit = Kit {
                peer: peer.unwrap(),
                calls: 0,
                after: 0,
                added: vec![],
                removed: vec![],
            };
            let mut text = TextLayoutCache::new();
            let shown = ui.store.path("shown");
            assert!(ui.store.set(shown, true.into()));
            ui.flush_mounts_with_app(SurfaceId::ROOT, None, &mut text, &mut kit)
                .unwrap();
            let live = ui.live_mount().unwrap();
            let item = live.named_node("item").unwrap();
            let peer_item = kit.peer.named_node("item").unwrap();
            // Both mounts own this extern, but only one owns each new source.
            assert_eq!(live.mounted_entry_name(), Some("App"));
            assert!(live.owns_write_root(&ui.tree, &ui.store, shown));
            assert!(live.owns_published_write(&ui.tree, &ui.store, item, shown));
            assert!(!live.owns_published_write(&ui.tree, &ui.store, peer_item, shown));
            assert!(
                kit.peer
                    .owns_published_write(&ui.tree, &ui.store, peer_item, shown)
            );
            assert!(ui.store.set(shown, false.into()));
            ui.flush_mounts_with_app(SurfaceId::ROOT, None, &mut text, &mut kit)
                .unwrap();
            assert_eq!(kit.calls, 2);
            assert!(ui.tree.kind(item).is_none());
            assert!(ui.tree.kind(peer_item).is_none());
            assert!(
                !ui.live_mount()
                    .unwrap()
                    .owns_published_write(&ui.tree, &ui.store, item, shown)
            );
            // Only the source hook depends on module metadata. All bundle
            // kinds report the creation and retirement of their write sources.
            assert_eq!(kit.after, if matches!(kind, Kind::Direct) { 0 } else { 2 });
            for changes in [&kit.added, &kit.removed] {
                assert_eq!(changes.iter().filter(|&&id| id == peer_item).count(), 1);
                assert_eq!(changes.iter().filter(|&&id| id == item).count(), 1);
            }
        }
    }

    #[test]
    fn builder_mount_settles_typed_instance_port_and_flushes_readback() {
        use fret_data::{
            HostBindableMount, PathOrigin,
            runtime::{BundleMountOptions, FretBundle},
        };

        let bundle = FretBundle::compile_single_module(
            r#"@fret(1)
export component App(inout query: String = state("default")) { text &output(query) }
"#,
        )
        .unwrap();
        let port_id = bundle.entry_ports("App").unwrap()[0].descriptor().port_id();
        let mut app = AppHost::with_mount(HostConfig::new("App", 320, 200), |parts| {
            LiveMount::mount_bundle(
                parts,
                &bundle,
                "App",
                BundleMountOptions::default()
                    .with_parameters(&[("query", UiValue::from("initial"))]),
            )
        })
        .unwrap();
        let ui = &mut app.primary;
        let mount = ui.live_mount().unwrap();
        let target = TargetSlot::EntryPort {
            mount: mount.mount_id(),
            port_id,
        };
        let output = mount.named_node("output").unwrap();
        let path = mount.entry_port_path(&ui.tree, &ui.store, port_id).unwrap();
        assert_eq!(ui.store.origin(path), Some(PathOrigin::Host));
        assert_eq!(
            ui.read_subpath(target.clone(), &[]),
            Some(UiValue::from("initial"))
        );
        assert!(
            ui.write_subpath(target.clone(), &[], UiValue::Bool(false))
                .is_err()
        );
        ui.write_subpath(target, &[], UiValue::from("canonical"))
            .unwrap();
        struct App;
        impl HostApp for App {}
        let mut text = TextLayoutCache::new();
        ui.flush_mounts_with_app(SurfaceId::ROOT, None, &mut text, &mut App)
            .unwrap();
        assert_eq!(ui.tree.text_content(output).unwrap().as_str(), "canonical");
    }

    #[test]
    fn surface_and_action_context_resolve_live_entry_proposals() {
        use fret_core::{CommitPolicy, EditMode, EditPhase, ValueEdit};
        use fret_data::{
            HostBindableMount,
            runtime::{BundleMountOptions, FretBundle},
        };
        let bundle = FretBundle::compile_single_module(
            r#"@fret(1)
struct Settings { enabled: Bool, count: Int }
export component Panel(inout settings: Settings) { row &editor(value <=>? settings.count) }
"#,
        )
        .unwrap();
        let port_id = bundle.entry_ports("Panel").unwrap()[0]
            .descriptor()
            .port_id();
        let mut app = AppHost::with_mount(HostConfig::new("Panel", 320, 200), |parts| {
            LiveMount::mount_bundle(
                parts,
                &bundle,
                "Panel",
                BundleMountOptions::default().with_parameters(&[(
                    "settings",
                    UiValue::from(vec![UiValue::Bool(false), UiValue::I64(1)]),
                )]),
            )
        })
        .unwrap();
        let ui = app.primary.as_mut();
        let mount = ui.live_mount().unwrap();
        let source = mount.named_node("editor").unwrap();
        let root = mount.entry_port_path(&ui.tree, &ui.store, port_id).unwrap();
        let slot = TargetSlot::EntryPort {
            mount: mount.mount_id(),
            port_id,
        };
        let mut text = TextLayoutCache::new();
        let mut clipboard = ClipboardService::default();
        let mut textures = TextureUploads::default();
        let mut queue = Vec::new();
        for n in [2, 3] {
            assert!(ui.tree.edit_bound_value(
                source,
                "value",
                ValueEdit::new(
                    EditMode::Absolute(UiValue::I64(n)),
                    EditPhase::Commit,
                    CommitPolicy::Change,
                    Default::default()
                )
            ));
            let frame = ui.store.publish_frame(&mut ui.tree, []).unwrap();
            let [published] = frame.actions() else {
                panic!("missing projected edit")
            };
            let settle = |backend: &mut dyn SettleBackend| {
                assert_eq!(backend.mounted_entry_name(), Some("Panel"));
                let action = backend.resolve_published_write(published).unwrap();
                let UiAction::SetPath {
                    path,
                    mode: EditMode::Absolute(value),
                    ..
                } = &action
                else {
                    panic!()
                };
                let (target, steps) = backend.resolve_write_lens(*path).unwrap();
                assert_eq!(target, root);
                assert_eq!(steps.full_steps(), &[PathStep::Index(1)]);
                let rev = backend
                    .write_subpath(slot.clone(), steps.full_steps(), value.clone())
                    .unwrap();
                backend.acknowledge_port(&action, Ok((value.clone(), rev)));
            };
            if n == 2 {
                settle(ui);
            } else {
                settle(&mut ActionContext::new(
                    SurfaceId::ROOT,
                    ui,
                    &mut textures,
                    &mut clipboard,
                    &mut text,
                    &mut queue,
                ));
            }
            assert_eq!(
                ui.read_subpath(slot.clone(), &[PathStep::Index(1)]),
                Some(UiValue::I64(n))
            );
        }
    }

    #[test]
    fn managed_mount_acknowledges_the_controller_edit() {
        use fret_base::{ControlEvent, ControlInput, DraftPhase};
        use fret_core::{ChangeSource, EditPhase, SeatId};
        use fret_data::{
            SettleToken, StackPath, WriteContext,
            runtime::{BundleMountOptions, FretBundle},
        };

        let bundle = FretBundle::compile_single_module(
            r#"@fret(1)
export component App(inout checked: Bool = state(false)) {
    toggle &control(value <=>? checked) {
        text &trigger("Toggle") @wire(headless::Toggle::Trigger) as export part trigger
    }
}
"#,
        )
        .unwrap();
        let port_id = bundle.entry_ports("App").unwrap()[0].descriptor().port_id();
        let mut app = AppHost::with_mount(HostConfig::new("App", 320, 200), |parts| {
            LiveMount::mount_bundle(
                parts,
                &bundle,
                "App",
                BundleMountOptions::default().with_parameters(&[("checked", UiValue::Bool(false))]),
            )
        })
        .unwrap();
        let ui = &mut app.primary;
        let mount = ui.live_mount().unwrap();
        let target = mount.named_node("trigger").unwrap();
        let slot = TargetSlot::EntryPort {
            mount: mount.mount_id(),
            port_id,
        };
        let edit = ui
            .controls
            .handle(
                &mut ui.tree,
                &mut ui.store,
                ui.root,
                ControlInput::new(
                    target,
                    ChangeSource::Agent,
                    SeatId::PRIMARY,
                    ControlEvent::Commit(UiValue::Bool(true)),
                ),
            )
            .unwrap();
        let action = ui
            .store
            .publish_frame(&mut ui.tree, [])
            .unwrap()
            .into_actions()
            .find(|action| ui.controls.edit_key_for_action(action) == Some(edit))
            .unwrap();
        assert_eq!(
            ui.controls.state(edit.control()).unwrap().draft_phase(),
            Some(DraftPhase::Settling)
        );
        let context = WriteContext::new(
            EditPhase::Commit,
            edit.seat(),
            fret_core::TransactionId(edit.tx()),
        )
        .with_edit_key(&action);
        let _settled = SettleToken::new(ui.as_mut(), slot, StackPath::default(), context)
            .commit_raw(UiValue::Bool(true));
        let state = ui.controls.state(edit.control()).unwrap();
        assert_eq!(state.accepted_value(), &UiValue::Bool(true));
        assert!(state.edit_key().is_none());
    }

    #[test]
    fn action_context_splits_surface_and_session_services() {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
        let mut text = TextLayoutCache::new();
        let mut clipboard = ClipboardService::default();
        let mut textures = TextureUploads::default();
        let mut queue = vec![HostCommand::Redraw(SurfaceId::ROOT)];
        let mut ctx = ActionContext::new(
            SurfaceId::ROOT,
            &mut ui,
            &mut textures,
            &mut clipboard,
            &mut text,
            &mut queue,
        );
        let ActionContextParts {
            ui,
            text,
            clipboard,
            textures,
            mut commands,
        } = ctx.parts_mut();
        ui.layout(
            fret_render::UiSurface::ScreenOverlay {
                width: 32.0,
                height: 24.0,
                scale_factor: 1.0,
            },
            text,
        )
        .unwrap();
        assert!(matches!(
            clipboard.read_preferred(&[], 0),
            Err(crate::ClipboardError::ContentUnavailable)
        ));
        textures
            .upload_rgba8(fret_render::TextureId(1), 1, 1, &[255; 4])
            .unwrap();
        commands.push(HostCommand::Exit);
        assert!(ui.tree.visual_bounds(root).is_some());
        assert_eq!(textures.revision(), 1);
        assert!(matches!(
            queue.as_slice(),
            [HostCommand::Redraw(SurfaceId::ROOT), HostCommand::Exit]
        ));
    }

    #[test]
    fn builder_installs_hooks_and_per_surface_gear_before_startup() {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
        let mut config = HostConfig::new("Workbench", 960, 600);
        config.backend = crate::HostBackend::Cpu;
        let idle = SurfaceId(2);
        let builder = AppHost::new(config, ui);
        assert_eq!(
            builder.driver.present_gear(SurfaceId::ROOT),
            PresentGear::ReactiveDemand
        );

        let builder = builder
            .with_fonts(FontPolicy::BundledOnly)
            .with_present_gear(PresentGear::ContinuousSim)
            .with_surface_gear(idle, PresentGear::ReactiveDemand)
            .with_blackbox()
            .on_action(|_, _| {});
        #[cfg(feature = "backend-wgpu")]
        let builder = builder.bind_render_slot("viewport", |_, _| {});

        let mut host = builder.into_session().unwrap();
        assert_eq!(
            host.text_cache_mut().has_fonts(),
            cfg!(feature = "bundled-fonts")
        );
        assert!(host.driver_mut().continues(SurfaceId::ROOT, true, false));
        assert!(!host.driver_mut().continues(idle, true, true));
        #[cfg(feature = "backend-wgpu")]
        {
            let mut list = fret_render::DrawList::new();
            list.push(fret_render::DrawCmd::RenderSlot {
                id: crate::render_slot_id("viewport"),
                bounds: fret_render::Rect::new(0.0, 0.0, 32.0, 24.0),
            });
            assert!(host.render_slots().has_active(&list));
        }
    }

    #[cfg(feature = "backend-wgpu")]
    #[test]
    fn builtin_materials_host_app_registers_liquid_glass_and_recovers_after_device_loss() {
        use crate::{SharedGpuConfig, SharedGpuContext};

        fn noop_shared_gpu() -> SharedGpuContext {
            let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
            descriptor.backends = wgpu::Backends::NOOP;
            descriptor.backend_options.noop = wgpu::NoopBackendOptions::enabled();
            let instance = wgpu::Instance::new(descriptor);
            let adapter = pollster::block_on(instance.request_adapter(&Default::default()))
                .expect("noop adapter");
            let (device, queue) = pollster::block_on(adapter.request_device(&Default::default()))
                .expect("noop device");
            let config = SharedGpuConfig::new(instance, adapter, device, queue, Default::default());
            SharedGpuContext::from_shared(&config)
                .expect("shared gpu init")
                .expect("shared gpu available")
        }

        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
        let builder =
            AppHost::new(HostConfig::new("Glass", 320, 200), ui).with_builtin_materials(true);
        assert!(builder.builtin_materials());

        let mut wrapped = BuiltinMaterialsHostApp::new(());
        let mut gpu = noop_shared_gpu();
        let target = fret_wgpu::PassTargetKey::new(wgpu::TextureFormat::Bgra8UnormSrgb);
        wrapped.prepare_gpu_target(SurfaceId::ROOT, &mut gpu, target);
        let id = wrapped
            .liquid_glass_material_id()
            .expect("liquid glass registered");
        assert_eq!(
            gpu.renderer
                .material_id(fret_render::liquid_glass::LIQUID_GLASS_MATERIAL),
            Some(id)
        );

        // GPU loss & recovery clears cached registration and re-registers on the replacement GPU.
        wrapped.purge_gpu_resources();
        assert_eq!(wrapped.liquid_glass_material_id(), None);
        let mut replacement = noop_shared_gpu();
        wrapped.on_gpu_recovered(&mut replacement);
        wrapped.prepare_gpu_target(SurfaceId::ROOT, &mut replacement, target);
        let recovered = wrapped
            .liquid_glass_material_id()
            .expect("liquid glass re-registered after recovery");
        assert_eq!(
            replacement
                .renderer
                .material_id(fret_render::liquid_glass::LIQUID_GLASS_MATERIAL),
            Some(recovered)
        );
    }

    #[test]
    fn into_session_preserves_builtin_materials_and_with_profiler() {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
        let backdrop = crate::liquid_glass::LiquidGlassBackdropConfig::new()
            .with_blur_radius(10.0)
            .with_saturation(1.25)
            .with_padding(52.0);
        let session = AppHost::new(HostConfig::new("SessionParity", 320, 200), ui)
            .with_liquid_glass_backdrop(backdrop)
            .with_profiler(fret_render::RecordingProfiler::default())
            .into_session()
            .expect("session builds cleanly");
        assert_eq!(session.builtin_materials_config(), Some(backdrop));
        assert!(session.has_profiler());
    }
}
