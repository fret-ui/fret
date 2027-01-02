mod capture;
#[cfg(feature = "backend-wgpu")]
mod gpu;
mod pond;
mod window;

use std::time::{Duration, Instant};

use fret_base::{BaseRuntime, CONTROL_TAGS, UiSurfaceRuntime};
use fret_core::{
    InputEvent, InputResponse, NodeId, NodeKind, PointerButton, PointerId, Transform2d, UiAction,
    UiTree,
    input::{DispatchOptions, PointerPhase},
    layout::ViewportMetrics,
    paint::PaintCache,
    text::TextLayoutCache,
};
use fret_data::{
    DataStore, HostBindableMount, PathId,
    frame::{SurfaceFrame, SurfaceFrameInput},
    runtime::{BundleMountOptions, FretBundle, MountedBundle},
};
use fret_render::{DrawList, TextureId, UiSurface, UvRect};

use pond::{DOSES_AT_GOAL, Pond};

pub use capture::capture;
pub use window::run;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const SIZE: [u32; 2] = [528, 528];
const ART: TextureId = TextureId(1);
const SILHOUETTE: TextureId = TextureId(2);
const FOREGROUND: TextureId = TextureId(3);
const ACTIONS: &[&str] = &["water.add", "water.undo"];

struct VolumePaths {
    amount: PathId,
    progress: PathId,
    full: PathId,
    empty: PathId,
    caption: PathId,
}

impl VolumePaths {
    fn new(store: &mut DataStore) -> Self {
        Self {
            amount: store.path("water.amount"),
            progress: store.path("water.goal_progress"),
            full: store.path("water.full"),
            empty: store.path("water.empty"),
            caption: store.path("water.caption"),
        }
    }

    fn extern_paths(&self) -> [PathId; 5] {
        [
            self.amount,
            self.progress,
            self.full,
            self.empty,
            self.caption,
        ]
    }

    fn publish(&self, store: &mut DataStore, count: usize) {
        let centiliters = count * 25;
        let remaining = DOSES_AT_GOAL - count;
        let _ = store.set(
            self.amount,
            format!("{}.{:02}", centiliters / 100, centiliters % 100).into(),
        );
        let _ = store.set(
            self.progress,
            match remaining {
                0 => "Goal reached".into(),
                1 => "1 glass to go".into(),
                n => format!("{n} glasses to go").into(),
            },
        );
        let _ = store.set(self.full, (count == DOSES_AT_GOAL).into());
        let _ = store.set(self.empty, (count == 0).into());
    }
}

#[allow(dead_code)]
struct SceneNodes {
    water: NodeId,
    odometers: [NodeId; 2],
}

fn bind_scene_nodes(tree: &mut UiTree, mount: &impl HostBindableMount) -> Result<SceneNodes> {
    for (name, texture) in [
        ("water", ART),
        ("foreground", FOREGROUND),
        ("dry_mask", SILHOUETTE),
        ("wet_mask", SILHOUETTE),
    ] {
        let id = mount.named_node(name).ok_or("missing water viewport")?;
        tree.node_mut(id)?
            .set_kind(NodeKind::viewport(Some(texture), UvRect::FULL, false))?;
    }
    Ok(SceneNodes {
        water: mount.named_node("water").ok_or("missing water viewport")?,
        odometers: [
            mount
                .named_node("dry_odometer")
                .ok_or("missing dry odometer")?,
            mount
                .named_node("wet_odometer")
                .ok_or("missing wet odometer")?,
        ],
    })
}

#[allow(dead_code)]
fn apply_odometer_motion(tree: &mut UiTree, odometers: [NodeId; 2], pond: &Pond) -> Result<()> {
    let (line, tilt) = pond.odometer_motion();
    for node in odometers {
        tree.node_mut(node)?.set_transform(Transform2d {
            translate: [27.0, line * 420.0 - 54.0],
            rotation: tilt,
            ..Default::default()
        })?;
    }
    Ok(())
}

#[allow(dead_code)]
struct Tracker {
    tree: UiTree,
    text: TextLayoutCache,
    list: DrawList,
    paint: PaintCache,
    store: DataStore,
    base: BaseRuntime,
    mount: MountedBundle,
    pond: Pond,
    inertia: pond::WindowInertia,
    paths: VolumePaths,
    nodes: SceneNodes,
}

#[allow(dead_code)]
impl Tracker {
    fn new() -> Result<Self> {
        Self::with_pond(Pond::new())
    }

    fn with_pond(pond: Pond) -> Result<Self> {
        let source = FretBundle::compile_single_module(include_str!("scene.fret"))?;
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let mut base = BaseRuntime::default();
        let paths = VolumePaths::new(&mut store);
        let extern_paths = paths.extern_paths();
        let mount = source.mount(
            "WaterTracker",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&extern_paths)
                .with_actions(ACTIONS)
                .with_tags(CONTROL_TAGS),
        )?;
        base.attach_bundle(&mut tree, &mut store, &mount)?;
        let nodes = bind_scene_nodes(&mut tree, &mount)?;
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
            inertia: Default::default(),
            paths,
            nodes,
        };
        tracker.publish_volume()?;
        Ok(tracker)
    }

    fn root(&self) -> NodeId {
        self.mount.root()
    }

    fn publish_volume(&mut self) -> Result<()> {
        self.paths.publish(&mut self.store, self.pond.doses);
        self.mount.flush(&mut self.tree, &mut self.store)?;
        Ok(())
    }

    fn on_window_moved(&mut self, position: [i32; 2], scale: f32, now: Instant) {
        if let Some([dx, dy]) = self.inertia.sample(position, scale, now) {
            self.pond.apply_window_impulse(dx, dy);
        }
    }

    fn dispatch(&mut self, event: InputEvent) -> Result<InputResponse> {
        let root = self.root();
        if let InputEvent::PointerMove { point, delta, .. } = &event
            && let Some(bounds) = self.tree.bounds(self.nodes.water)
        {
            self.pond.stir(
                (point[0] - bounds.x) / bounds.width,
                (point[1] - bounds.y) / bounds.height,
                delta[0] / bounds.width,
                delta[1] / bounds.height,
            );
        }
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
        for item in batch.actions() {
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
        if self.tree.reduced_motion() {
            self.pond.settle();
        } else {
            self.pond.advance(dt);
        }
        apply_odometer_motion(&mut self.tree, self.nodes.odometers, &self.pond)?;
        let input = SurfaceFrameInput::new(
            self.root(),
            ViewportMetrics::new(surface.logical_size().into()),
            surface.scale_factor(),
            dt.as_secs_f32(),
        )
        .for_surface(surface);
        UiSurfaceRuntime::new(
            SurfaceFrame::new(
                &mut self.tree,
                &mut self.store,
                &mut self.text,
                &mut self.paint,
                &mut self.list,
            ),
            &mut self.base,
        )
        .step_with_bundles(input, [&mut self.mount], SurfaceFrameInput::layout)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
