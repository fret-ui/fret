//! The native host's built-in DevTools skin and diagnostic overlay.

use std::sync::{Arc, OnceLock};

use fret_base::CONTROL_TAGS;
use fret_core::{
    NodeId, UiTree,
    layout::Length,
    paint::{PaintOverlay, PaintOverlayContext},
};
use fret_data::{
    BlueprintError, DataStore, UiValue,
    blueprint::parse_blueprint_with_tags,
    patch::{CompiledModule, MountedBlueprint},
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
        let density = preference("$env.scale")
            .and_then(UiValue::as_f64)
            .map(|scale| scale as f32)
            .filter(|scale| scale.is_finite() && *scale > 0.0)
            .unwrap_or(1.0);
        Self {
            theme,
            row_height: ROW_HEIGHT_DP * density,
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
        let theme = store.path(Self::THEME);
        let height = store.path(Self::HEIGHT);
        let _ = store.set(theme, self.theme.into());
        let _ = store.set(height, UiValue::Length(Length::Px(self.row_height)));
        Ok(())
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
        let appearance = Self::read(tree, store, root);
        let skin = appearance.skin()?;
        store.with_mount_inputs(Self::INPUTS, |store| {
            appearance.publish(store)?;
            let bundle_style = store.path(Self::BUNDLE_STYLE);
            let _ = store.set(bundle_style, UiValue::Null);
            tools.open(tree, store, root, parent, &skin)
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
        mounts: &mut [&mut MountedBlueprint],
    ) -> Result<(), DevToolsError> {
        tools.check_owner(tree, store)?;
        let appearance = Self::read(tree, store, root);
        if *self != appearance {
            let skin = appearance.skin()?;
            // Element rows are separate mounts with a fixed stride and may be idle.
            store.with_mount_inputs(Self::INPUTS, |store| {
                appearance.publish(store)?;
                tools.replace_skin(tree, store, mounts, &skin)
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

    pub(crate) fn set_overlays(
        &mut self,
        marks: &'a [OverlayDescriptor],
        app: Option<&'a mut dyn PaintOverlay>,
    ) {
        self.marks = marks;
        self.app = app;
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
        if context.node == self.root && !self.marks.is_empty() {
            out.push(DrawCmd::PushClip(ClipShape::rect(context.bounds)));
            for mark in self.marks {
                if let Some(color) = mark.color {
                    out.push_quad(
                        mark.rect,
                        Color::TRANSPARENT,
                        BorderWidths::all(1.0),
                        context.opacity,
                        QuadPaint {
                            border_color: color,
                            ..QuadPaint::default()
                        },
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
}
