use std::fmt;

use dockspace::{DockLayout, ItemId, ItemKeyMap};
use fret_core::text::TextLayoutCache;
use fret_data::frame::PublishedAction;

use crate::session::{DockChromeTheme, DockMetrics, HostedSurface};
use crate::{
    ClipboardService, FontPolicy, HostApp, HostCommand, HostConfig, HostError, HostSession,
    PresentGear, SurfaceId, TextureUploadError, TextureUploads,
};
#[cfg(feature = "backend-wgpu")]
use crate::{RenderSlotContext, RenderSlots};

/// App services available while handling a published action.
pub struct ActionContext<'a> {
    pub surface: SurfaceId,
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
    pub ui: &'a mut HostedSurface,
    pub text: &'a mut TextLayoutCache,
    pub clipboard: &'a mut ClipboardService,
    pub textures: &'a mut TextureUploads,
    pub commands: ActionCommands<'a>,
}

/// Appends commands to be executed after action delivery.
#[derive(Debug)]
pub struct ActionCommands<'a>(&'a mut Vec<HostCommand>);

impl ActionCommands<'_> {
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

    pub fn command(&mut self, command: HostCommand) {
        self.commands.push(command);
    }
}

pub(crate) type ActionHandler = Box<dyn FnMut(&mut ActionContext<'_>, &PublishedAction)>;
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
            #[cfg(feature = "backend-wgpu")]
            slots: RenderSlots::default(),
        }
    }

    #[cfg(feature = "backend-wgpu")]
    pub fn with_gpu(mut self, gpu: crate::session::SharedGpuConfig) -> Self {
        self.gpu = Some(gpu);
        self
    }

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

    pub fn with_tab(
        mut self,
        id: SurfaceId,
        ui: impl Into<Box<HostedSurface>>,
        lifecycle: fret_core::behaviors::KeepLifecycle,
    ) -> Self {
        self.tabs.push((id, ui.into(), lifecycle));
        self
    }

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

    pub fn with_present_gear(mut self, gear: PresentGear) -> Self {
        self.driver.set_present_gear(gear);
        self
    }

    pub fn with_surface_gear(mut self, surface: SurfaceId, gear: PresentGear) -> Self {
        self.driver.set_surface_gear(surface, gear);
        self
    }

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

    #[cfg(feature = "external-driver")]
    pub fn with_external_driver(mut self, config: crate::automation::ExternalDriverConfig) -> Self {
        self.external_driver = Some(config);
        self
    }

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
        shell.install_app_hooks(
            driver,
            on_action,
            #[cfg(feature = "backend-wgpu")]
            slots,
        );
        Ok(shell)
    }
}

#[cfg(test)]
mod tests {
    use fret_core::{NodeKind, NodeStyle, UiTree};

    use super::*;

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
        config.backend = crate::HostBackend::Cpu;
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
}
