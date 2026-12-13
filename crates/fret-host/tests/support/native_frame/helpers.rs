use fret_core::layout::{Length, ViewportMetrics};
use fret_core::paint::{PaintOverlay, PaintOverlayContext};
use fret_core::text::TextLayoutCache;
use fret_core::{
    CursorIcon, CursorResolver, InputEvent, InputResponse, NodeId, NodeKind, NodeStyle, UiTree,
};
use fret_data::{frame::SurfaceFrameInput, patch::MountedBlueprint};
use fret_render::{DrawList, MaterialId, Rect};

use crate::SurfaceId;
use crate::session::{ClipboardService, HostApp, HostedSurface};

pub(super) const SURFACE: SurfaceId = SurfaceId::ROOT;
pub(super) const CONTENT: MaterialId = MaterialId(1);
pub(super) const OVERLAY: MaterialId = MaterialId(2);

pub(super) struct MountedApp(pub(super) MountedBlueprint);

impl HostApp for MountedApp {
    fn frame_mounts(&mut self, _: SurfaceId) -> impl Iterator<Item = &mut MountedBlueprint> {
        std::iter::once(&mut self.0)
    }
}

pub(super) fn mount_controls(source: &str) -> (HostedSurface, MountedApp, SurfaceFrameInput) {
    let mut tree = UiTree::new();
    let mut store = fret_data::DataStore::new();
    let mut controls = fret_base::BaseRuntime::default();
    let mount = controls
        .mount(
            &mut tree,
            &mut store,
            fret_data::parse_blueprint(source).unwrap(),
            "Main",
            Default::default(),
        )
        .unwrap();
    let root = mount.root();
    let input = SurfaceFrameInput::new(root, ViewportMetrics::new([120.0, 80.0]), 1.0, 0.0);
    (
        HostedSurface::new(tree, store, controls, root),
        MountedApp(mount),
        input,
    )
}

pub(super) struct ExternalWidget {
    pub(super) id: NodeId,
    pub(super) payload: u8,
    pub(super) resolve_cursor: Box<CursorResolver<'static>>,
}

impl PaintOverlay for ExternalWidget {
    fn bounds(&self, node: NodeId, bounds: Rect) -> Option<Rect> {
        (node == self.id).then_some(bounds)
    }

    fn paint(&mut self, _: &UiTree, context: PaintOverlayContext, out: &mut DrawList) {
        out.push_material(context.bounds, OVERLAY, &[self.payload], context.opacity, 4);
    }
}

impl HostApp for ExternalWidget {
    fn paint_overlay(&mut self, _: SurfaceId) -> Option<&mut dyn PaintOverlay> {
        Some(self)
    }

    fn cursor_resolver(&self, _: SurfaceId) -> Option<&CursorResolver<'_>> {
        Some(&self.resolve_cursor)
    }

    fn on_actions(
        &mut self,
        _: SurfaceId,
        ui: &mut HostedSurface,
        event: Option<&InputEvent>,
        _: &mut InputResponse,
        _: &mut ClipboardService,
        _: &mut TextLayoutCache,
    ) -> Vec<crate::session::HostCommand> {
        if matches!(event, Some(InputEvent::PointerMove { .. })) {
            self.payload += 1;
            ui.tree.request_anim_frame(self.id);
        }
        Vec::new()
    }
}

pub(super) fn external_widget() -> (HostedSurface, ExternalWidget, SurfaceFrameInput) {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Px(100.0);
            style.height = Length::Px(30.0);
        }),
    );
    tree.spawn_child(
        root,
        NodeKind::custom(CONTENT),
        NodeStyle::default().with(|style| {
            style.width = Length::Px(15.0);
            style.height = Length::Px(15.0);
        }),
    )
    .unwrap();
    let app = ExternalWidget {
        id: root,
        payload: 0,
        resolve_cursor: Box::new(move |id, [x, _]| {
            (id == root).then_some(if x < 40.0 {
                CursorIcon::Crosshair
            } else {
                CursorIcon::Grab
            })
        }),
    };
    let ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
    let input = SurfaceFrameInput::new(root, ViewportMetrics::new([100.0, 30.0]), 1.0, 0.016);
    (ui, app, input)
}
