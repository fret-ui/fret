mod cards;
mod document;
mod input;
mod replay;
pub use replay::{capture, headless};

use fret_base::{BaseRuntime, CONTROL_TAGS, UiSurfaceRuntime};
use fret_compiler::{CompileOptions, MemoryPackageFs, compile_package};
use fret_core::{
    DirtyFlags, InputDeviceId, InputEvent, InputResponse, NodeId, PathId, UiAction, UiTree,
    UiValue,
    paint::{PaintOverlay, PaintOverlayContext},
    text::*,
};
use fret_data::{
    BlueprintError, DataStore,
    frame::SurfaceFrameInput,
    runtime::{BundleMountOptions, FretBundle, MountedBundle},
};
#[cfg(feature = "backend-cpu")]
use fret_host::SharedCpuContext;
#[cfg(feature = "backend-wgpu")]
use fret_host::SharedGpuContext;
use fret_host::{
    AppHost, ClipboardService, HostApp, HostBackend, HostCommand, HostConfig, SurfaceId,
    TextSurfaceHostBridge, session::HostedSurface,
};
#[cfg(any(feature = "backend-wgpu", feature = "backend-cpu"))]
use fret_host::{FrameRequests, session::RedrawPolicy};
use fret_render::{DrawList, Rect};
use fret_rich_doc::{ParentId, RichBlockId};
use fret_rich_editor::{CompanionSemanticItem, RichEditorConfig, RichEditorTheme, RichEditorView};
use std::collections::HashMap;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const SIZE: [u32; 2] = [1280, 800];
const ACTIONS: &[&str] = &[
    "document.theme",
    "document.home",
    "document.section",
    "document.source",
    "document.end",
    "document.stream",
    "document.direction",
    "document.undo",
    "document.redo",
    "document.copy",
    "document.paste",
];
const PALETTES: [&str; 3] = ["Light", "Dark", "High Contrast"];
const SEMANTIC_LIMIT: usize = 128;

fn chrome() -> Result<FretBundle> {
    let mut package = MemoryPackageFs::new();
    package.insert_text(
        "notebook/fret.toml",
        r#"[package]
name = "notebook"
version = "1.0.0"
role = "app"
entry = "src/chrome.fret"
"#,
    );
    package.insert_text("notebook/src/chrome.fret", include_str!("chrome.fret"));
    let output = compile_package(&package, "notebook", None, &CompileOptions::default());
    let bytes = output
        .fretb
        .ok_or_else(|| format!("chrome diagnostics: {:?}", output.diagnostics))?;
    Ok(FretBundle::from_fretb(&bytes, &Default::default())?)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StreamState {
    Sending(usize),
    AwaitingFinish,
}

struct Workbench {
    chrome: MountedBundle,
    paths: [PathId; 4],
    view: RichEditorView,
    bridge: TextSurfaceHostBridge,
    cards: cards::Cards,
    pending_backfill: bool,
    semantics: Vec<CompanionSemanticItem>,
    painted_chrome: Vec<CompanionSemanticItem>,
    semantic_root: NodeId,
    semantic_nodes: HashMap<(RichBlockId, u32), NodeId>,
    semantic_order: Vec<NodeId>,
    syntax_epoch: Option<u64>,
    outline_rev: u64,
    sections: Vec<RichBlockId>,
    sources: Vec<RichBlockId>,
    palette: usize,
    rtl: bool,
    selecting: bool,
    stream: Option<StreamState>,
    bounds: Rect,
    status: String,
}
impl Workbench {
    fn new() -> Result<(Self, HostedSurface, TextLayoutCache)> {
        let (mut tree, mut store, mut controls) =
            (UiTree::new(), DataStore::new(), BaseRuntime::default());
        let paths = [
            "document.status",
            "document.palette",
            "document.rtl",
            "document.streaming",
        ]
        .map(|name| store.path(name));
        for (path, value) in paths.into_iter().zip([
            UiValue::from(""),
            PALETTES[0].into(),
            false.into(),
            false.into(),
        ]) {
            let _ = store.set(path, value);
        }
        let chrome = chrome()?.mount(
            "Chrome",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_tags(CONTROL_TAGS)
                .with_extern_paths(&paths)
                .with_actions(ACTIONS),
        )?;
        controls.attach_bundle(&mut tree, &mut store, &chrome)?;
        let node = tree
            .find_by_key(chrome.root(), "document")
            .ok_or("missing document slot")?;
        let semantic_root = chrome
            .host_slot("document_a11y")
            .ok_or("missing document structure")?;
        let mut bridge = TextSurfaceHostBridge::new(node);
        bridge.mount(&mut tree);
        let ui = HostedSurface::new(tree, store, controls, chrome.root());
        let mut text = TextLayoutCache::new();
        document::register_fonts(&mut text);
        let doc = document::build_mega_document();
        let outline_rev = doc.state().revision();
        let (sections, sources) = document::outline(doc.state());
        let config = RichEditorConfig::default().with(|c| {
            c.markdown_shortcuts = true;
            c.show_authoring_chrome = true;
            c.heading_sizes[0] = 36.;
            c.projection.max_runs = SEMANTIC_LIMIT;
        });
        let theme = RichEditorTheme::light();
        let mut view = RichEditorView::new(doc, config, theme.clone());
        view.set_focused(false);
        let cards = cards::Cards::install(&mut view, &mut text);
        cards.set_theme(&theme);
        Ok((
            Self {
                chrome,
                paths,
                view,
                bridge,
                cards,
                pending_backfill: false,
                semantics: Vec::new(),
                painted_chrome: Vec::new(),
                semantic_root,
                semantic_nodes: HashMap::new(),
                semantic_order: Vec::new(),
                syntax_epoch: None,
                outline_rev,
                sections,
                sources,
                palette: 0,
                rtl: false,
                selecting: false,
                stream: None,
                bounds: Rect::default(),
                status: String::new(),
            },
            ui,
            text,
        ))
    }
    fn focus(&mut self, tree: &mut UiTree, root: NodeId) {
        let before = self.bridge.active_seat();
        if self.bridge.sync_focus(tree, root, &mut self.view) {
            self.selecting = false;
            self.view.cancel_block_drag();
        }
        let seat = self.bridge.active_seat();
        if self.view.is_focused() != seat.is_some() {
            self.view.set_focused(seat.is_some());
        }
        if let Some(seat) = seat
            && before != Some(seat)
        {
            let mut stamp = self.view.a11y_meta().target_stamp();
            stamp.session_gen += 1;
            stamp.seat = seat;
            self.view.attach_input(stamp);
        }
    }
    fn prepare(&mut self, bounds: Rect, text: &mut TextLayoutCache, step_syntax: bool) {
        use std::fmt::Write;
        self.bounds = bounds;
        let view = &mut self.view;
        let mut stats = if step_syntax {
            view.prepare_frame(bounds, text)
        } else {
            view.reprepare_geometry(bounds, text)
        };
        let (changed, pending) = self.cards.backfill(view);
        if changed {
            let extra = view.reprepare_geometry(bounds, text);
            stats.visited_rows += extra.visited_rows;
            stats.shape_count += extra.shape_count;
        }
        self.pending_backfill = pending || (changed && self.cards.needs_backfill(view));
        view.companion_semantics(&mut self.semantics);
        self.status.clear();
        write!(
            &mut self.status,
            "{} blocks     /     {} rows     /     Code slots {} / 16     /     {} accessibility nodes     /     {} rows visited   ·   {} shaped",
            view.state().total_blocks(), view.state().visible_row_count(), view.mounted_code_slots(),
            self.semantics.len(), stats.visited_rows, stats.shape_count,
        ).unwrap();
    }
    fn sync_semantics(
        &mut self,
        tree: &mut UiTree,
    ) -> std::result::Result<(), fret_core::TreeError> {
        use fret_core::{HitMode, NodeKind, NodeStyle};
        self.semantic_nodes.retain(|&key, id| {
            if self
                .semantics
                .iter()
                .any(|item| (item.block_id, item.sub_id) == key)
            {
                return true;
            }
            let _ = tree.remove_subtree(*id);
            false
        });
        // The projection is parent-first, including menu items, links and table cells.
        for item in &self.semantics {
            let parent = item
                .parent
                .map_or(self.semantic_root, |key| self.semantic_nodes[&key]);
            let key = (item.block_id, item.sub_id);
            let id = match self
                .semantic_nodes
                .get(&key)
                .copied()
                .filter(|&id| tree.kind(id).is_some())
            {
                Some(id) => {
                    if tree.parent(id) != Some(parent) {
                        tree.append_child(parent, id)?;
                    }
                    id
                }
                None => {
                    let id = tree.spawn_child(parent, NodeKind::Box, NodeStyle::default())?;
                    tree.set_hit_mode(id, HitMode::None)?;
                    self.semantic_nodes.insert(key, id);
                    id
                }
            };
            if tree.authored_semantics(id) != Some(&item.node) {
                tree.node_mut(id)?.set_semantics(Some(item.node.clone()))?;
            }
            tree.node_mut(id)?.set_bounds(item.bounds)?;
        }
        // A row entering above retained siblings must also precede them in reading order.
        for (key, parent) in std::iter::once((None, self.semantic_root)).chain(
            self.semantic_nodes
                .iter()
                .map(|(&key, &id)| (Some(key), id)),
        ) {
            if tree.children(parent).len() > 1 {
                self.semantic_order.clear();
                self.semantic_order.extend(
                    self.semantics
                        .iter()
                        .filter(|item| item.parent == key)
                        .map(|item| self.semantic_nodes[&(item.block_id, item.sub_id)]),
                );
                tree.reorder_children(parent, &self.semantic_order)?;
            }
        }
        Ok(())
    }
    fn prepare_surface_geometry(
        &mut self,
        tree: &mut UiTree,
        text: &mut TextLayoutCache,
        step_syntax: bool,
    ) {
        if let Some(bounds) = tree.visual_bounds(self.bridge.node()) {
            self.prepare(bounds, text, step_syntax);
            if let Err(e) = self.sync_semantics(tree) {
                eprintln!("Document structure: {e}");
            }
            if self.pending_backfill || self.view.has_pending_syntax_work() {
                tree.request_anim_frame(self.bridge.node());
            }
        }
    }
    fn refresh(&mut self, ui: &mut HostedSurface) {
        self.bridge.invalidate_geometry();
        ui.tree.mark_dirty(self.bridge.node(), DirtyFlags::PAINT);
        for (path, value) in self.paths[1..].iter().zip([
            PALETTES[self.palette].into(),
            self.rtl.into(),
            self.stream.is_some().into(),
        ]) {
            let _ = ui.store.set(*path, value);
        }
    }
    fn begin_stream(&mut self) -> Result<()> {
        if self.stream.is_none() {
            let start = self.view.state().child_count(ParentId::Root)?;
            self.view
                .begin_markdown_stream(ParentId::Root, start, Default::default())?;
            self.stream = Some(StreamState::Sending(0));
        }
        Ok(())
    }
    fn advance(&mut self) -> Result<()> {
        let Some(StreamState::Sending(at)) = self.stream else {
            return Ok(());
        };
        let bytes = document::BULLETIN.as_bytes();
        let end = (at + 4).min(bytes.len());
        self.view.push_markdown_stream_bytes(&bytes[at..end])?;
        if end == bytes.len() {
            self.view.finish_markdown_stream()?;
            self.stream = self
                .view
                .is_streaming_markdown()
                .then_some(StreamState::AwaitingFinish);
        } else {
            self.stream = Some(StreamState::Sending(end));
        }
        if !self.view.is_composing() {
            self.view.set_scroll(self.view.scroll_limit());
        }
        Ok(())
    }
    fn poll_stream(&mut self) -> bool {
        if let Some(error) = self.view.take_stream_error() {
            eprintln!("Stream stopped: {error}");
            self.view.cancel_markdown_stream();
            self.stream = None;
            return true;
        }
        if self.stream.is_some() && !self.view.is_streaming_markdown() {
            self.stream = None;
            return true;
        }
        false
    }
    #[cfg(any(feature = "backend-wgpu", feature = "backend-cpu"))]
    fn prepare_host_frame(
        &mut self,
        ui: &mut HostedSurface,
        input: SurfaceFrameInput,
        text: &mut TextLayoutCache,
    ) -> FrameRequests {
        let paint_rev = self.view.paint_rev();
        self.view.set_scale_factor(input.scale_factor());
        self.cards.set_scale_factor(text, input.scale_factor());
        let sending = matches!(self.stream, Some(StreamState::Sending(_)));
        if let Err(e) = self.advance() {
            eprintln!("Stream stopped: {e}");
            self.stream = None;
            self.view.cancel_markdown_stream();
        }
        if self.poll_stream()
            || sending
            || self.view.paint_rev() != paint_rev
            || self.pending_backfill
            || self.view.has_pending_syntax_work()
        {
            self.refresh(ui);
            FrameRequests::new(RedrawPolicy::Continuous, Vec::new())
        } else {
            FrameRequests::default()
        }
    }
}
impl PaintOverlay for Workbench {
    fn bounds(&self, node: NodeId, bounds: Rect) -> Option<Rect> {
        (node == self.bridge.node()).then_some(bounds)
    }
    fn paint(&mut self, _: &UiTree, ctx: PaintOverlayContext, out: &mut DrawList) {
        if ctx.node == self.bridge.node() {
            self.view.paint(out);
            self.painted_chrome.clear();
            self.painted_chrome.extend(
                self.semantics
                    .iter()
                    .filter(|item| {
                        matches!(
                            item.node.role,
                            fret_core::semantics::SemanticsRole::Menu
                                | fret_core::semantics::SemanticsRole::MenuItem
                                | fret_core::semantics::SemanticsRole::Toolbar
                        )
                    })
                    .cloned(),
            );
        }
    }
}
impl HostApp for Workbench {
    fn frame_mounts(&mut self, _: SurfaceId) -> impl Iterator<Item = &mut MountedBundle> {
        std::iter::once(&mut self.chrome)
    }
    fn flush_surface_mounts(
        &mut self,
        _: SurfaceId,
        runtime: &mut UiSurfaceRuntime<'_>,
    ) -> std::result::Result<(), BlueprintError> {
        runtime.flush([&mut self.chrome])?;
        if runtime.is_layout_feedback() {
            let f = &mut runtime.frame;
            self.focus(f.tree_mut(), self.chrome.root());
            let epoch = f.tree_mut().active_frame_epoch();
            let step = epoch.is_some() && epoch != self.syntax_epoch;
            if step {
                self.syntax_epoch = epoch;
            }
            let (tree, text) = f.tree_text_mut();
            self.prepare_surface_geometry(tree, text, step);
            if f.store_mut().get(self.paths[0]).and_then(UiValue::as_str)
                != Some(self.status.as_str())
            {
                let _ = f
                    .store_mut()
                    .set(self.paths[0], self.status.as_str().into());
                f.tree_mut().request_anim_frame(self.chrome.root());
            }
        }
        Ok(())
    }
    fn paint_overlay(&mut self, _: SurfaceId) -> Option<&mut dyn PaintOverlay> {
        Some(self)
    }
    #[cfg(feature = "backend-wgpu")]
    fn before_frame(
        &mut self,
        _: SurfaceId,
        ui: &mut HostedSurface,
        _: &mut SharedGpuContext,
        _: &mut wgpu::CommandEncoder,
        input: SurfaceFrameInput,
        text: &mut TextLayoutCache,
    ) -> FrameRequests {
        self.prepare_host_frame(ui, input, text)
    }
    #[cfg(feature = "backend-cpu")]
    fn before_cpu_frame(
        &mut self,
        _: SurfaceId,
        ui: &mut HostedSurface,
        _: &mut SharedCpuContext,
        input: SurfaceFrameInput,
        text: &mut TextLayoutCache,
    ) -> FrameRequests {
        self.prepare_host_frame(ui, input, text)
    }
    fn intercept_input_for_device(
        &mut self,
        _: SurfaceId,
        ui: &mut HostedSurface,
        device: InputDeviceId,
        event: &InputEvent,
    ) -> bool {
        self.bridge.observe_device_input(&ui.tree, device, event);
        false
    }
    fn on_actions(
        &mut self,
        _: SurfaceId,
        ui: &mut HostedSurface,
        event: Option<&InputEvent>,
        response: &mut InputResponse,
        clipboard: &mut ClipboardService,
        text: &mut TextLayoutCache,
    ) -> Vec<HostCommand> {
        let result = self.dispatch(ui, event, response, clipboard, text);
        let stream_changed = self.poll_stream();
        match result {
            Ok(false) if !stream_changed => return vec![],
            Err(e) => eprintln!("Document command: {e}"),
            Ok(_) => (),
        }
        self.refresh(ui);
        vec![HostCommand::Redraw(SurfaceId::ROOT)]
    }
    fn sync_custom_ime(
        &mut self,
        _: SurfaceId,
        ui: &mut HostedSurface,
        text: &mut TextLayoutCache,
    ) {
        self.focus(&mut ui.tree, ui.root);
        self.prepare_surface_geometry(&mut ui.tree, text, false);
        let y = self.view.scroll_y();
        self.bridge.sync_ime(ui, &mut self.view, (0., y));
        // The bridge can finish an input batch during IME publication.
        if self.poll_stream() {
            self.refresh(ui);
        }
    }
    fn custom_text_input(
        &mut self,
        _: SurfaceId,
        ui: &mut HostedSurface,
        node: NodeId,
        request: TextInputRequest,
    ) -> std::result::Result<TextInputOutcome, TextInputError> {
        if node != self.bridge.node() {
            return Err(TextInputError::Unavailable);
        }
        let outcome = self.bridge.apply_input(&mut self.view, request);
        if self.poll_stream() || outcome.is_ok() {
            self.refresh(ui);
        }
        outcome
    }
    fn handle_semantic_action(
        &mut self,
        _: SurfaceId,
        ui: &mut HostedSurface,
        request: fret_core::semantics::SemanticActionRequest,
    ) -> bool {
        let Some((&(block_id, sub_id), _)) = self
            .semantic_nodes
            .iter()
            .find(|&(_, &id)| id == request.target())
        else {
            return false;
        };
        if ui.tree.semantics_id(request.target()) != request.semantics_id()
            || !matches!(
                self.view
                    .apply_companion_sub_action(block_id, sub_id, request.action()),
                Ok(true)
            )
        {
            return false;
        }
        self.refresh(ui);
        true
    }
    fn publish_custom_text_a11y(
        &mut self,
        _: SurfaceId,
        ui: &HostedSurface,
        _: &mut TextLayoutCache,
        bridge: &mut fret_host::a11y::Accessibility,
    ) {
        let _ = self
            .bridge
            .publish(&ui.tree, bridge, &self.view, (0., self.view.scroll_y()));
    }
    fn custom_text_action(
        &mut self,
        _: SurfaceId,
        ui: &mut HostedSurface,
        node: NodeId,
        action: TextA11yAction,
    ) -> bool {
        if node != self.bridge.node() || self.bridge.accessibility(&mut self.view, action).is_err()
        {
            return false;
        }
        self.refresh(ui);
        true
    }
}
pub fn run(backend: HostBackend) -> Result<()> {
    let (app, ui, text) = Workbench::new()?;
    let mut config = HostConfig::new("Rich Document Workbench", SIZE[0], SIZE[1]);
    config.min_size = Some([720, 540]);
    config.backend = backend;
    AppHost::new(config, ui).with_text_cache(text).run(app)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use fret_rich_doc::{Block, BlockKind, DocumentId, RichDocument};

    #[test]
    fn geometry_feedback_waits_for_the_next_host_frame_when_cards_are_pending() -> Result<()> {
        let (mut app, _, mut text) = Workbench::new()?;
        let card = Block::new(
            BlockKind::CustomHostBlock {
                kind: "survey".into(),
                payload: vec![],
            },
            "",
        );
        let doc = RichDocument::new(
            DocumentId(std::num::NonZeroU64::MIN),
            Default::default(),
            vec![card; 2],
        )?;
        let ids = doc.state().root_ids();
        let config =
            RichEditorConfig::default().with(|c| c.max_height_backfill_rounds_per_frame = 1);
        app.view = RichEditorView::new(doc, config, Default::default());
        app.cards = cards::Cards::install(&mut app.view, &mut text);
        let bounds = Rect::new(0., 0., 800., 600.);
        for (scale, expanded) in [(1., 0), (1.5, 1), (1.5, 0)] {
            app.view.set_scale_factor(scale);
            app.cards.set_scale_factor(&mut text, scale);
            app.cards.toggle(ids[expanded]);
            app.prepare(bounds, &mut text, true);
            assert!(app.pending_backfill);
            app.prepare(bounds, &mut text, false);
            assert!(app.pending_backfill);
            app.prepare(bounds, &mut text, true);
            assert!(!app.pending_backfill);
            for (i, &id) in ids.iter().enumerate() {
                let height = app.view.query().block_rect(id).unwrap().height;
                assert_eq!(height, if i == expanded { 112. } else { 80. });
            }
        }
        Ok(())
    }
}
