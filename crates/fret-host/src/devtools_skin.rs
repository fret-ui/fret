//! The native host's built-in DevTools skin and diagnostic overlay.

use std::sync::{Arc, OnceLock};

use fret_base::CONTROL_TAGS;
use fret_core::{
    NodeId, UiTree,
    layout::Length,
    paint::{PaintOverlay, PaintOverlayContext},
};
use fret_data::{
    BlueprintError, DataStore, UiValue, blueprint::parse_blueprint_with_tags,
    patch::CompiledModule, runtime::MountedBundle,
};
use fret_devtools::{DevTools, DevToolsError, DevToolsParts, DevToolsSkin, OverlayDescriptor};
use fret_render::{BorderWidths, ClipShape, Color, DrawCmd, DrawList, QuadPaint, Rect};

const ROW_HEIGHT_DP: f32 = 24.0;

/// Tracks the theme and row density applied to an open host DevTools surface.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Appearance {
    theme: &'static str,
    row_height: f32,
}

impl Appearance {
    const THEME: &str = "host.devtools.theme";
    const HEIGHT: &str = "host.devtools.row_height";
    const INPUTS: [&str; 3] = [Self::THEME, Self::HEIGHT, Self::BUNDLE_STYLE];
    pub(crate) const BUNDLE_STYLE: &str = "host.devtools.bundle_style";

    fn read(tree: &UiTree, store: &DataStore, root: NodeId) -> Self {
        let preference = |name| {
            store
                .surface_environment_path(tree.id(), root, name)
                .and_then(|path| store.get(path))
        };
        let theme = if preference("$env.high-contrast").and_then(UiValue::as_bool) == Some(true) {
            "high-contrast"
        } else if preference("$env.color-scheme").and_then(UiValue::as_str) == Some("light") {
            "light"
        } else {
            "dark"
        };
        let density = store.surface_hud_scale(tree.id(), root);
        Self {
            theme,
            row_height: ROW_HEIGHT_DP * density,
        }
    }

    fn write_input(
        store: &mut DataStore,
        name: &'static str,
        value: UiValue,
    ) -> Result<(), DevToolsError> {
        let path = store.path(name);
        if store.get(path) == Some(&value) || store.set(path, value) {
            Ok(())
        } else {
            Err(DevToolsError::InvalidPort(name))
        }
    }

    fn publish(self, store: &mut DataStore) -> Result<(), DevToolsError> {
        for name in Self::INPUTS {
            if let Some(path) = store.find_path(name)
                && store.public_value(path).is_none()
            {
                return Err(DevToolsError::InvalidPort(name));
            }
        }
        Self::write_input(store, Self::THEME, self.theme.into())?;
        Self::write_input(
            store,
            Self::HEIGHT,
            UiValue::Length(Length::Px(self.row_height)),
        )
    }

    fn skin(self) -> Result<DevToolsSkin, BlueprintError> {
        static MODULE: OnceLock<Arc<CompiledModule>> = OnceLock::new();
        let module = if let Some(module) = MODULE.get() {
            Arc::clone(module)
        } else {
            let tags = [DevToolsParts::TAGS, CONTROL_TAGS].concat();
            let compiled = parse_blueprint_with_tags(include_str!("session/devtools.fret"), &tags)?
                .compile(&tags)?;
            Arc::clone(MODULE.get_or_init(|| compiled))
        };
        Ok(DevToolsSkin::new(
            module,
            "HostDevTools",
            "HostDevToolsRow",
            self.row_height,
            32,
        ))
    }

    /// Opens DevTools with the built-in skin selected from the inspected surface environment.
    pub fn open(
        &mut self,
        tools: &mut DevTools,
        tree: &mut UiTree,
        store: &mut DataStore,
        root: NodeId,
        parent: NodeId,
    ) -> Result<(), DevToolsError> {
        if tools.is_open() {
            return Err(DevToolsError::AlreadyOpen);
        }
        if tree.kind(root).is_none() || tree.kind(parent).is_none() {
            return Err(fret_core::TreeError::MissingNode.into());
        }
        let skin = Self::read(tree, store, root).skin()?;
        self.open_with_skin(tools, tree, store, root, parent, &skin)
    }

    /// Opens DevTools with a caller-supplied skin after publishing the inspected surface
    /// appearance (`host.devtools.theme`, `host.devtools.row_height`, and `host.devtools.bundle_style`).
    pub fn open_with_skin(
        &mut self,
        tools: &mut DevTools,
        tree: &mut UiTree,
        store: &mut DataStore,
        root: NodeId,
        parent: NodeId,
        skin: &DevToolsSkin,
    ) -> Result<(), DevToolsError> {
        if tools.is_open() {
            return Err(DevToolsError::AlreadyOpen);
        }
        if tree.kind(root).is_none() || tree.kind(parent).is_none() {
            return Err(fret_core::TreeError::MissingNode.into());
        }
        let appearance = Self::read(tree, store, root);
        store.with_mount_inputs(Self::INPUTS, |store| {
            appearance.publish(store)?;
            Self::write_input(store, Self::BUNDLE_STYLE, UiValue::Null)?;
            tools.open(tree, store, root, parent, skin)
        })?;
        *self = appearance;
        Ok(())
    }

    /// Updates the open skin when the inspected surface's appearance changes.
    pub fn refresh(
        &mut self,
        tools: &mut DevTools,
        tree: &mut UiTree,
        store: &mut DataStore,
        root: NodeId,
        mounts: &mut [&mut MountedBundle],
    ) -> Result<(), DevToolsError> {
        tools.check_owner(tree, store)?;
        let appearance = Self::read(tree, store, root);
        if *self != appearance {
            let skin = appearance.skin()?;
            // Element rows are separate mounts with a fixed stride and may be idle.
            self.refresh_with_skin(tools, tree, store, root, mounts, &skin)?;
        }
        Ok(())
    }

    /// Updates the open caller-supplied skin when the inspected surface's appearance or skin changes.
    pub fn refresh_with_skin(
        &mut self,
        tools: &mut DevTools,
        tree: &mut UiTree,
        store: &mut DataStore,
        root: NodeId,
        mounts: &mut [&mut MountedBundle],
        skin: &DevToolsSkin,
    ) -> Result<(), DevToolsError> {
        tools.check_owner(tree, store)?;
        let appearance = Self::read(tree, store, root);
        if *self != appearance || !tools.matches_skin(skin) {
            store.with_mount_inputs(Self::INPUTS, |store| {
                appearance.publish(store)?;
                tools.replace_skin(tree, store, mounts, skin)
            })?;
            *self = appearance;
        }
        Ok(())
    }
}

/// Paints DevTools marks over the inspected root alongside an optional application overlay.
pub struct DiagnosticOverlay<'a> {
    root: NodeId,
    marks: &'a [OverlayDescriptor],
    app: Option<&'a mut dyn PaintOverlay>,
}

impl<'a> DiagnosticOverlay<'a> {
    /// Creates an overlay for the given surface root.
    pub fn new(
        root: NodeId,
        marks: &'a [OverlayDescriptor],
        app: Option<&'a mut dyn PaintOverlay>,
    ) -> Self {
        Self { root, marks, app }
    }
}

impl PaintOverlay for DiagnosticOverlay<'_> {
    fn bounds(&self, node: NodeId, bounds: Rect) -> Option<Rect> {
        let app = self.app.as_ref().and_then(|app| app.bounds(node, bounds));
        if node == self.root && !self.marks.is_empty() {
            Some(
                app.and_then(|app| bounds.bounding_union(app))
                    .unwrap_or(bounds),
            )
        } else {
            app
        }
    }

    fn paint(&mut self, tree: &UiTree, context: PaintOverlayContext, out: &mut DrawList) {
        if let Some(app) = &mut self.app
            && app.bounds(context.node, context.bounds).is_some()
        {
            app.paint(tree, context, out);
        }
        self.paint_marks(context, out);
    }

    fn paint_with_text(
        &mut self,
        tree: &UiTree,
        context: PaintOverlayContext,
        text_cache: &mut fret_core::text::TextLayoutCache,
        out: &mut DrawList,
    ) {
        if let Some(app) = &mut self.app
            && app.bounds(context.node, context.bounds).is_some()
        {
            app.paint_with_text(tree, context, text_cache, out);
        }
        self.paint_marks(context, out);
    }
}

impl DiagnosticOverlay<'_> {
    fn paint_marks(&self, context: PaintOverlayContext, out: &mut DrawList) {
        if context.node == self.root && !self.marks.is_empty() {
            out.push(DrawCmd::PushClip(ClipShape::rect(context.bounds)));
            for mark in self.marks {
                if let Some(color) = mark.color() {
                    out.push_quad(
                        mark.rect(),
                        Color::TRANSPARENT,
                        BorderWidths::all(1.0),
                        context.opacity,
                        QuadPaint::default().with(|paint| paint.border_color = color),
                    );
                }
            }
            out.push(DrawCmd::PopClip);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fret_core::NodeKind;

    fn surface() -> (UiTree, NodeId) {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, Default::default());
        (tree, root)
    }

    fn values(store: &DataStore) -> [Option<UiValue>; 3] {
        Appearance::INPUTS.map(|name| {
            store
                .find_path(name)
                .and_then(|path| store.get(path))
                .cloned()
        })
    }

    #[test]
    fn already_open_preserves_the_live_bundle_style() {
        let (mut tree, root) = surface();
        let mut store = DataStore::new();
        let mut tools = DevTools::default();
        let mut appearance = Appearance::default();
        appearance
            .open(&mut tools, &mut tree, &mut store, root, root)
            .unwrap();
        let style = store.find_path(Appearance::BUNDLE_STYLE).unwrap();
        let model = UiValue::Object(Arc::new(
            [
                ("available".into(), true.into()),
                ("properties".into(), UiValue::List([].into())),
            ]
            .into(),
        ));
        assert!(store.set(style, model));
        let before = values(&store);
        let revision = store.value_revision();
        assert!(matches!(
            appearance.open(&mut tools, &mut tree, &mut store, root, root),
            Err(DevToolsError::AlreadyOpen)
        ));
        assert_eq!(values(&store), before);
        assert_eq!(store.value_revision(), revision);
    }

    #[test]
    fn failed_open_restores_existing_values_and_removes_new_paths() {
        let (mut tree, root) = surface();
        let mut tools = DevTools::default();
        let mut store = DataStore::new();
        Appearance::default()
            .open(&mut tools, &mut tree, &mut store, root, root)
            .unwrap();
        let mut candidate = DataStore::new();
        let theme = candidate.path(Appearance::THEME);
        assert!(candidate.set(theme, "prior".into()));
        let style = candidate.path(Appearance::BUNDLE_STYLE);
        assert!(candidate.set(style, true.into()));
        let before = values(&candidate);
        let mut appearance = Appearance::default();
        assert!(matches!(
            appearance.open(
                &mut DevTools::default(),
                &mut tree,
                &mut candidate,
                root,
                root
            ),
            Err(DevToolsError::ObserverInUse)
        ));
        assert_eq!(values(&candidate), before);
        assert_eq!(appearance, Appearance::default());
    }

    #[test]
    fn failed_replacement_restores_actual_inputs_even_when_the_cache_differs() {
        let (mut tree, root) = surface();
        let parent = tree.spawn(NodeKind::Box, Default::default());
        tree.append_child(root, parent).unwrap();
        let mut store = DataStore::new();
        let mut tools = DevTools::default();
        Appearance::default()
            .open(&mut tools, &mut tree, &mut store, root, parent)
            .unwrap();
        let theme = store.find_path(Appearance::THEME).unwrap();
        let height = store.find_path(Appearance::HEIGHT).unwrap();
        assert!(store.set(theme, "custom".into()));
        assert!(store.set(height, UiValue::Length(Length::Px(17.0))));
        assert!(tree.remove_subtree(parent));
        let before = values(&store);
        let mut appearance = Appearance::default();
        assert!(matches!(
            appearance.refresh(&mut tools, &mut tree, &mut store, root, &mut []),
            Err(DevToolsError::Tree(fret_core::TreeError::MissingNode))
        ));
        assert_eq!(values(&store), before);
        assert_eq!(appearance, Appearance::default());
    }

    #[test]
    fn refresh_rejects_foreign_owners_before_publishing_any_inputs() {
        let (mut tree, root) = surface();
        let mut tools = DevTools::default();
        let mut store = DataStore::new();
        let mut appearance = Appearance::default();
        appearance
            .open(&mut tools, &mut tree, &mut store, root, root)
            .unwrap();
        let (mut other, other_root) = surface();
        let mut foreign = DataStore::new();
        let theme = foreign.path(Appearance::THEME);
        assert!(foreign.set(theme, "custom".into()));
        let before = values(&foreign);
        let revision = foreign.value_revision();
        for mut current in [appearance, Appearance::default()] {
            let prior = current;
            assert!(matches!(
                current.refresh(&mut tools, &mut other, &mut foreign, other_root, &mut []),
                Err(DevToolsError::ForeignOwner)
            ));
            assert_eq!(current, prior);
            assert_eq!(values(&foreign), before);
            assert_eq!(foreign.value_revision(), revision);
        }
    }

    fn custom_module() -> Arc<CompiledModule> {
        const SOURCE: &str = r#"@fret(1)
extern readonly tools_theme: String = "host.devtools.theme"
struct Empty {}
export component CustomPanel() {
    state view: String = "elements"
    state elements: Empty? = null
    state element_query: String = ""
    state style: Empty? = null
    state store_model: Empty? = null
    state store_query: String = ""
    state store_draft: String = ""
    state events: Empty? = null
    state perf: Empty? = null
    devtools_panel(key: "custom_panel") {
        col as part elements {
            text(tools_theme, key: "theme_label")
            scroll_view(axis: .y, w: 120dp, h: 64dp) {
                host_slot(key: "element_rows", w: .fill, h: .fit) as part element_rows
            }
        }
        frame as part style
        frame as part store
        frame as part events
        col as part perf {
            frame as part perf_plot
        }
    }
}
export component CustomRow() {
    state label: String = ""
    state depth: Int = 0
    state branch: Bool = false
    state expanded: Bool = false
    state selected: Bool = false
    devtools_element(h: 20dp) {
        text(label) as part item
    }
}
"#;
        let tags = [DevToolsParts::TAGS, CONTROL_TAGS].concat();
        parse_blueprint_with_tags(SOURCE, &tags)
            .unwrap()
            .compile(&tags)
            .unwrap()
    }

    fn custom_skin(row_height: f32) -> DevToolsSkin {
        DevToolsSkin::new(custom_module(), "CustomPanel", "CustomRow", row_height, 8)
    }

    #[test]
    fn open_and_refresh_with_skin_mount_caller_skin_and_track_environment() {
        let (mut tree, root) = surface();
        let parent = tree.spawn(NodeKind::Box, Default::default());
        tree.append_child(root, parent).unwrap();
        let mut store = DataStore::new();
        let mut tools = DevTools::default();
        let mut appearance = Appearance::default();
        let skin = custom_skin(20.0);

        appearance
            .open_with_skin(&mut tools, &mut tree, &mut store, root, parent, &skin)
            .unwrap();
        let panel_root = tools.root().unwrap();
        assert!(tree.find_by_key(panel_root, "custom_panel").is_some());
        assert_eq!(
            store.get(store.find_path(Appearance::THEME).unwrap()),
            Some(&UiValue::from("dark"))
        );

        let revision = store.value_revision();
        appearance
            .refresh_with_skin(&mut tools, &mut tree, &mut store, root, &mut [], &skin)
            .unwrap();
        assert_eq!(store.value_revision(), revision);
        assert_eq!(tools.root(), Some(panel_root));

        let mut env = fret_data::SurfaceEnvironment::new(
            fret_core::layout::ViewportMetrics::new([320.0, 240.0]),
            2.0,
            2.0,
        );
        env.color_scheme = Some(fret_data::ColorScheme::Light);
        store.set_surface_environment(&tree, root, env);
        appearance
            .refresh_with_skin(&mut tools, &mut tree, &mut store, root, &mut [], &skin)
            .unwrap();
        assert_eq!(
            store.get(store.find_path(Appearance::HEIGHT).unwrap()),
            Some(&UiValue::Length(Length::Px(24.0)))
        );
        store.set_surface_environment(&tree, root, env.with_hud_scale(2.0));
        let scaled = custom_skin(40.0);
        appearance
            .refresh_with_skin(&mut tools, &mut tree, &mut store, root, &mut [], &scaled)
            .unwrap();
        assert_eq!(
            store.get(store.find_path(Appearance::THEME).unwrap()),
            Some(&UiValue::from("light"))
        );
        assert_eq!(
            store.get(store.find_path(Appearance::HEIGHT).unwrap()),
            Some(&UiValue::Length(Length::Px(48.0)))
        );
        assert!(
            tree.find_by_key(tools.root().unwrap(), "custom_panel")
                .is_some()
        );
        assert!(matches!(
            appearance.open_with_skin(&mut tools, &mut tree, &mut store, root, parent, &skin),
            Err(DevToolsError::AlreadyOpen)
        ));

        tools.close(&mut tree, &mut store, &mut []).unwrap();
        appearance = Appearance::default();
        appearance
            .open(&mut tools, &mut tree, &mut store, root, parent)
            .unwrap();
        assert!(
            tree.find_by_key(tools.root().unwrap(), "show_elements")
                .is_some()
        );
    }

    #[test]
    fn failed_refresh_with_skin_restores_inputs_and_cached_appearance() {
        let (mut tree, root) = surface();
        let parent = tree.spawn(NodeKind::Box, Default::default());
        tree.append_child(root, parent).unwrap();
        let mut store = DataStore::new();
        let mut tools = DevTools::default();
        let mut appearance = Appearance::default();
        let skin = custom_skin(20.0);
        appearance
            .open_with_skin(&mut tools, &mut tree, &mut store, root, parent, &skin)
            .unwrap();
        let before = values(&store);
        let prior = appearance;
        let mut env = fret_data::SurfaceEnvironment::new(
            fret_core::layout::ViewportMetrics::new([320.0, 240.0]),
            1.0,
            1.0,
        );
        env.high_contrast = true;
        store.set_surface_environment(&tree, root, env);
        let invalid = DevToolsSkin::new(custom_module(), "MissingPanel", "CustomRow", 20.0, 8);
        assert!(matches!(
            appearance.refresh_with_skin(
                &mut tools,
                &mut tree,
                &mut store,
                root,
                &mut [],
                &invalid
            ),
            Err(DevToolsError::Blueprint(_))
        ));
        assert_eq!(values(&store), before);
        assert_eq!(appearance, prior);
        assert!(
            tree.find_by_key(tools.root().unwrap(), "custom_panel")
                .is_some()
        );
    }

    #[test]
    fn refresh_with_skin_replaces_changed_skin_in_same_environment() {
        let (mut tree, root) = surface();
        let parent = tree.spawn(NodeKind::Box, Default::default());
        tree.append_child(root, parent).unwrap();
        let mut store = DataStore::new();
        let mut tools = DevTools::default();
        let mut appearance = Appearance::default();
        let skin_a = custom_skin(20.0);
        let skin_b = custom_skin(28.0);
        appearance
            .open_with_skin(&mut tools, &mut tree, &mut store, root, parent, &skin_a)
            .unwrap();
        let before_root = tools.root().unwrap();
        assert!(tools.matches_skin(&skin_a));
        assert!(!tools.matches_skin(&skin_b));

        appearance
            .refresh_with_skin(&mut tools, &mut tree, &mut store, root, &mut [], &skin_b)
            .unwrap();
        assert_ne!(tools.root().unwrap(), before_root);
        assert!(tools.matches_skin(&skin_b));

        // Invalid replacement under the same environment must still be validated and fail.
        let invalid = DevToolsSkin::new(custom_module(), "MissingPanel", "CustomRow", 28.0, 8);
        assert!(matches!(
            appearance.refresh_with_skin(
                &mut tools,
                &mut tree,
                &mut store,
                root,
                &mut [],
                &invalid
            ),
            Err(DevToolsError::Blueprint(_))
        ));
        assert!(tools.matches_skin(&skin_b));
    }

    #[test]
    fn open_with_skin_rejects_unwritable_host_theme_port() {
        let (mut tree, root) = surface();
        let parent = tree.spawn(NodeKind::Box, Default::default());
        tree.append_child(root, parent).unwrap();
        let mut store = DataStore::new();
        let source = store.path("host.devtools.forced_theme");
        assert!(store.set(source, "forced".into()));
        let theme = store.path(Appearance::THEME);
        store
            .replace_computed([(theme, Some(fret_data::expr::CompiledExpr::Direct(source)))])
            .unwrap();
        let mut tools = DevTools::default();
        let mut appearance = Appearance::default();
        let skin = custom_skin(20.0);
        assert!(matches!(
            appearance.open_with_skin(&mut tools, &mut tree, &mut store, root, parent, &skin),
            Err(DevToolsError::InvalidPort(Appearance::THEME))
        ));
        assert!(!tools.is_open());
        assert_eq!(appearance, Appearance::default());
    }
}
