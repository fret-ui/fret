mod capture;
mod gpu;
mod pond;
mod window;

use std::time::Duration;

use fret_base::{BaseRuntime, CONTROL_TAGS};
use fret_core::{
    InputEvent, InputResponse, NodeId, NodeKind, PointerButton, PointerId, Transform2d, UiAction,
    UiTree,
    input::{DispatchOptions, PointerPhase},
    layout::ViewportMetrics,
    paint::{PaintCache, extract_draw_list},
    text::TextLayoutCache,
};
use fret_data::{
    DataStore, PathId, blueprint::parse_blueprint_with_tags, frame::SurfaceFrameInput,
    patch::MountedBlueprint,
};
use fret_render::{DrawList, TextureId, UiSurface, UvRect};

use pond::{DOSES_AT_GOAL, Pond};

pub use capture::capture;
pub use window::run;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const SIZE: [u32; 2] = [496, 644];
const ART: TextureId = TextureId(1);
const SILHOUETTE: TextureId = TextureId(2);

struct Tracker {
    tree: UiTree,
    text: TextLayoutCache,
    list: DrawList,
    paint: PaintCache,
    store: DataStore,
    base: BaseRuntime,
    mount: MountedBlueprint,
    pond: Pond,
    amount: PathId,
    progress: PathId,
    full: PathId,
    empty: PathId,
    odometers: [NodeId; 2],
    surface: Option<UiSurface>,
}

impl Tracker {
    fn new() -> Result<Self> {
        let source = parse_blueprint_with_tags(include_str!("scene.fret"), CONTROL_TAGS)?;
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let mut base = BaseRuntime::default();
        let pond = Pond::new();
        let amount = store.path("water.amount");
        let progress = store.path("water.goal_progress");
        let full = store.path("water.full");
        let empty = store.path("water.empty");
        let mount = base.mount(
            &mut tree,
            &mut store,
            source,
            "WaterTracker",
            Default::default(),
        )?;
        for (name, texture) in [
            ("water", ART),
            ("dry_mask", SILHOUETTE),
            ("wet_mask", SILHOUETTE),
        ] {
            let id = mount.named_node(name).ok_or("missing water viewport")?;
            tree.node_mut(id)?
                .set_kind(NodeKind::viewport(Some(texture), UvRect::FULL, false))?;
        }
        let odometers = [
            mount
                .named_node("dry_odometer")
                .ok_or("missing dry odometer")?,
            mount
                .named_node("wet_odometer")
                .ok_or("missing wet odometer")?,
        ];
        let mut text = TextLayoutCache::new();
        text.register_font_bytes(ttf_noto_sans::REGULAR);
        text.register_font_bytes(ttf_noto_sans::BOLD);
        let mut tracker = Self {
            tree,
            text,
            list: DrawList::new(),
            paint: PaintCache::new(),
            store,
            base,
            mount,
            pond,
            amount,
            progress,
            full,
            empty,
            odometers,
            surface: None,
        };
        tracker.publish_volume()?;
        Ok(tracker)
    }

    fn root(&self) -> NodeId {
        self.mount.root()
    }

    fn publish_volume(&mut self) -> Result<()> {
        let count = self.pond.doses;
        let centiliters = count * 25;
        let progress = (count * 100 + DOSES_AT_GOAL / 2) / DOSES_AT_GOAL;
        let _ = self.store.set(
            self.amount,
            format!("{}.{:02}", centiliters / 100, centiliters % 100).into(),
        );
        let _ = self.store.set(
            self.progress,
            if count == DOSES_AT_GOAL {
                "Daily goal reached".into()
            } else {
                format!("{progress}% of 2 L goal").into()
            },
        );
        let _ = self.store.set(self.full, (count == DOSES_AT_GOAL).into());
        let _ = self.store.set(self.empty, (count == 0).into());
        self.mount.flush(&mut self.tree, &mut self.store)?;
        Ok(())
    }

    fn dispatch(&mut self, event: InputEvent) -> Result<InputResponse> {
        let root = self.root();
        let response = self.base.dispatch(
            &mut self.tree,
            &mut self.store,
            root,
            event,
            DispatchOptions::default(),
        );
        let batch = self
            .store
            .publish_frame(&mut self.tree, [&mut self.mount])?;
        let mut changed = false;
        for item in batch.actions {
            if let UiAction::Trigger { action, .. } = item.action {
                changed |= match self.store.action_interner().resolve(action) {
                    Some("water.add") => self.pond.pour(),
                    Some("water.undo") => self.pond.undo(),
                    _ => false,
                };
            }
        }
        if changed {
            self.publish_volume()?;
        }
        Ok(response)
    }

    fn click(&mut self, name: &str) -> Result<()> {
        let node = self
            .mount
            .named_node(name)
            .ok_or("missing tracker control")?;
        let rect = self
            .tree
            .bounds(node)
            .ok_or("tracker control has no layout")?;
        let point = [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5];
        for phase in [
            PointerPhase::Down(PointerButton::Primary),
            PointerPhase::Up(PointerButton::Primary),
        ] {
            self.dispatch(phase.at(PointerId::Mouse, point))?;
        }
        Ok(())
    }

    fn frame(&mut self, surface: UiSurface, dt: Duration) -> Result<()> {
        let root = self.root();
        let input = SurfaceFrameInput::new(
            root,
            ViewportMetrics::new(surface.logical_size().into()),
            surface.scale_factor(),
            dt.as_secs_f32(),
        )
        .for_surface(surface);
        if self.surface != Some(surface) {
            input.publish_metrics(&self.tree, &mut self.store);
            self.mount.flush(&mut self.tree, &mut self.store)?;
            self.surface = Some(surface);
        }

        self.pond.advance(dt);
        let (bob, tilt) = self.pond.odometer_motion();
        for node in self.odometers {
            self.tree.node_mut(node)?.set_transform(Transform2d {
                translate: [0.0, bob],
                rotation: tilt,
                ..Default::default()
            })?;
        }
        input.layout(&mut self.tree, &mut self.text);
        extract_draw_list(
            &self.tree,
            root,
            &mut self.text,
            &mut self.paint,
            surface.scale_factor(),
            &mut self.list,
        );
        self.tree.clear_surface_visuals(root);
        self.tree.clear_dirty();
        Ok(())
    }
}

#[cfg(test)]
mod tests;
