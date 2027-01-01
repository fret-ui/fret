#![forbid(unsafe_code)]

#[path = "package.rs"]
mod package;
#[cfg(target_arch = "wasm32")]
#[path = "../showcase.rs"]
mod showcase;
mod stream {
    use super::{Arc, CompileOutput, SOURCE, StreamingCompiler};
    include!(concat!(env!("OUT_DIR"), "/snapshot.rs"));
}
const RELOCATION: &str =
    include_str!("../../../../crates/fret-host/examples/streaming_ui/relocation.fret");
include!(concat!(env!("OUT_DIR"), "/planner.rs"));

use fret_base::UiSurfaceRuntime;
use fret_core::{InputEvent, PointerId, UiAction, layout::ViewportMetrics, paint::PaintCache};
use fret_data::frame::{SurfaceFrame, SurfaceFrameInput};
use fret_render::{DrawList, UiSurface};

struct HostedSurface {
    tree: UiTree,
    store: DataStore,
    controls: BaseRuntime,
    root: NodeId,
}
impl HostedSurface {
    fn new(tree: UiTree, store: DataStore, controls: BaseRuntime, root: NodeId) -> Self {
        Self {
            tree,
            store,
            controls,
            root,
        }
    }
}

struct App {
    planner: Planner,
    ui: HostedSurface,
    text: TextLayoutCache,
    paint: PaintCache,
    list: DrawList,
    epoch: u64,
    pointer: Option<PointerId>,
    preserved: usize,
    generation: u32,
    pending: Option<(usize, Vec<u8>)>,
}

// Only verified, changed Relocation bundles cross the worker boundary.
struct Compiler {
    inner: StreamingCompiler<'static>,
    last: Option<Arc<CompileOutput>>,
}

impl Compiler {
    fn new() -> Result<Self> {
        Ok(Self {
            inner: compiler()?,
            last: None,
        })
    }

    fn push(&mut self, end: usize) -> Result<Vec<u8>> {
        if end <= self.inner.source().len() || !SOURCE.is_char_boundary(end) {
            return Err("Invalid stream boundary".into());
        }
        let snapshot = stream::snapshot(&mut self.inner, end)?;
        if let Some(output) = snapshot.output
            && output
                .public_interface
                .as_ref()
                .is_some_and(|api| api.mounts().any(|(name, _)| name == "Relocation"))
            && self
                .last
                .as_ref()
                .is_none_or(|last| !Arc::ptr_eq(last, &output) && last.fretb != output.fretb)
        {
            let bytes = output.fretb.clone().ok_or("Missing stream bundle")?;
            self.last = Some(output);
            return Ok(bytes);
        }
        if snapshot.end == SOURCE.len() && self.last.is_none() {
            return Err("Missing final Relocation mount".into());
        }
        Ok(Vec::new())
    }
}

impl Planner {
    fn bundles(&mut self) -> impl Iterator<Item = &mut MountedBundle> {
        std::iter::once(&mut self.chrome).chain(self.content.iter_mut())
    }
}

impl App {
    fn new(font: &[u8], reduced: bool) -> Result<Self> {
        let mut text = TextLayoutCache::new();
        if text.register_font_bytes(font) == 0 {
            return Err("Could not register Inter".into());
        }
        package::init(font);
        let (planner, mut ui, text) = Planner::new(text)?;
        ui.tree.set_reduced_motion(reduced);
        let mut paint = PaintCache::new();
        paint.enable_damage_tracking();
        Ok(Self {
            planner,
            ui,
            text,
            paint,
            list: DrawList::new(),
            epoch: 0,
            pointer: None,
            preserved: 0,
            generation: 0,
            pending: None,
        })
    }

    fn command(&mut self, action: &str) -> Result<()> {
        if action == "replay.restart" {
            self.generation = self.generation.wrapping_add(1);
            self.pending = None;
            self.pointer = None;
            self.preserved = 0;
        }
        self.planner.action(&mut self.ui, action)
    }

    fn end(&self) -> usize {
        self.planner
            .cursor
            .checked_sub(1)
            .map_or(0, |i| self.planner.boundaries[i])
    }

    fn dispatch(&mut self, event: InputEvent) -> Result<bool> {
        let ui = &mut self.ui;
        let id = event.pointer_id();
        let response = ui.controls.dispatch(
            &mut ui.tree,
            &mut ui.store,
            ui.root,
            event,
            Default::default(),
        );
        // Commit edits before another token can trigger streaming reconciliation.
        let batch = UiSurfaceRuntime::new(
            SurfaceFrame {
                tree: &mut ui.tree,
                store: &mut ui.store,
                text: &mut self.text,
                paint_cache: &mut self.paint,
                draw_list: &mut self.list,
            },
            &mut ui.controls,
        )
        .publish(self.planner.bundles(), |_, _, _, _| {})?;
        self.planner.update_previews(ui);
        // The scroll view and replay buttons can also capture a pointer. Count only
        // a live slider edit, including drags that started on the track.
        let captured = id.or(self.pointer).filter(|&id| {
            ui.tree.pointer_capture(id).is_some_and(|capture| {
                ui.controls
                    .part_owner(capture.target())
                    .is_some_and(|owner| {
                        ui.controls
                            .state(owner.control())
                            .is_some_and(|state| state.edit_key().is_some())
                    })
            })
        });
        if self.pointer != captured {
            self.preserved = 0;
        }
        self.pointer = captured;
        for item in batch.actions() {
            if let UiAction::Trigger { action, .. } = item.action {
                let name = self.ui.store.action_interner().resolve(action);
                if let Some(&action) = ACTIONS.iter().find(|&&a| Some(a) == name) {
                    self.command(action)?;
                }
            }
        }
        Ok(response.consumed)
    }

    fn tick(&mut self, surface: UiSurface, dt: Duration, elapsed: Duration) -> Result<bool> {
        let ui = &mut self.ui;
        let capture = self.pointer.and_then(|id| ui.tree.pointer_capture(id));
        let before = self.planner.publications;
        self.planner.advance(ui, elapsed)?;
        if self.planner.playing
            && let Some((end, bytes)) = self.pending.take()
        {
            if !bytes.is_empty() {
                self.planner.publish(ui, &bytes)?;
            }
            if end == SOURCE.len() {
                self.planner.complete = true;
                self.planner.playing = false;
                self.planner.status(ui)?;
            }
        }
        self.epoch += 1;
        let input = SurfaceFrameInput::new(
            ui.root,
            ViewportMetrics::new(surface.logical_size().into()),
            surface.scale_factor(),
            dt.as_secs_f32(),
        )
        .for_surface(surface)
        .with_frame_epoch(self.epoch);
        let frame = UiSurfaceRuntime::new(
            SurfaceFrame {
                tree: &mut ui.tree,
                store: &mut ui.store,
                text: &mut self.text,
                paint_cache: &mut self.paint,
                draw_list: &mut self.list,
            },
            &mut ui.controls,
        )
        .step_with_bundles(input, self.planner.bundles(), SurfaceFrameInput::layout)?;
        ui.tree.drain_cues().for_each(drop);
        if let Some(id) = self.pointer {
            if capture.is_some() && ui.tree.pointer_capture(id) == capture {
                self.preserved += self.planner.publications - before;
            } else {
                self.pointer = None;
                self.preserved = 0;
            }
        }
        Ok(self.planner.playing || frame.motion_busy)
    }

    #[cfg(target_arch = "wasm32")]
    fn paint(&self) -> (&DrawList, &TextLayoutCache) {
        (&self.list, &self.text)
    }
    #[cfg(target_arch = "wasm32")]
    fn damage(&self) -> fret_render::DamageRegion {
        self.paint.damage_region()
    }
    #[cfg(target_arch = "wasm32")]
    const TEXTURES: &[(fret_render::TextureId, u32)] = &[];
    #[cfg(target_arch = "wasm32")]
    fn textures(&self) -> [(fret_render::TextureId, u32, &[u8]); 0] {
        []
    }
}

#[cfg(target_arch = "wasm32")]
use showcase::Demo;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::*;
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen]
impl Demo {
    // Share the browser's compiled module with the worker without a second download.
    pub fn worker_module(&self) -> JsValue {
        wasm_bindgen::module()
    }
    pub fn end(&self) -> usize {
        self.0.end()
    }
    pub fn generation(&self) -> u32 {
        self.0.generation
    }
    pub fn receive(&mut self, generation: u32, end: usize, bytes: Vec<u8>) {
        if generation == self.0.generation {
            self.0.pending = Some((end, bytes));
        }
    }
    pub fn speed(&mut self, rate: u32) -> std::result::Result<(), JsError> {
        if matches!(rate, 18 | 36 | 60) {
            self.0.planner.speed = rate;
            self.0
                .planner
                .status(&mut self.0.ui)
                .map_err(showcase::error)?;
        }
        Ok(())
    }
    pub fn tokens(&self) -> usize {
        self.0.planner.cursor
    }
    pub fn publications(&self) -> usize {
        self.0.planner.publications
    }
    pub fn preserved(&self) -> usize {
        self.0.preserved
    }
    pub fn playing(&self) -> bool {
        self.0.planner.playing
    }
    pub fn complete(&self) -> bool {
        self.0.planner.complete
    }
    pub fn rate(&self) -> u32 {
        self.0.planner.rate()
    }
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen]
pub struct WorkerCompiler(Compiler);

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen]
impl WorkerCompiler {
    #[wasm_bindgen(constructor)]
    pub fn new(font: &[u8]) -> std::result::Result<WorkerCompiler, JsError> {
        package::init(font);
        Compiler::new().map(Self).map_err(showcase::error)
    }
    pub fn push(&mut self, end: usize) -> std::result::Result<Vec<u8>, JsError> {
        self.0.push(end).map_err(showcase::error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fret_core::{PointerButton, input::PointerPhase};
    #[test]
    fn streaming_keeps_live_slider_draft_and_capture() -> Result<()> {
        let mut app = App::new(
            include_bytes!("../../../../registries/fret-ui-app/fonts/InterVariable.ttf"),
            false,
        )?;
        let surface = UiSurface::ScreenOverlay {
            width: SIZE[0] as f32,
            height: SIZE[1] as f32,
            scale_factor: 1.0,
        };
        let dt = Duration::from_millis(28);
        app.tick(surface, dt, dt)?;
        app.command("replay.toggle")?;
        app.tick(surface, dt, dt)?;
        assert_eq!(app.planner.cursor, 1);
        app.command("replay.toggle")?;
        let mut worker = Compiler::new()?;
        let mut compile = |app: &mut App| -> Result<()> {
            // Simulate a busy worker coalescing six tokens per publication attempt.
            app.tick(
                surface,
                Duration::from_millis(50),
                Duration::from_millis(167),
            )?;
            let end = app.end();
            app.pending = Some((end, worker.push(end)?));
            app.tick(surface, Duration::ZERO, Duration::ZERO)?;
            Ok(())
        };
        while !SOURCE[..app.end()].contains("Look at the comfort margin") {
            compile(&mut app)?;
        }
        let state = |app: &App| {
            app.planner
                .control_state(&app.ui, SLIDERS[0])
                .unwrap()
                .displayed_value()
                .as_f64()
                .unwrap()
        };
        let thumb = app
            .planner
            .control_state(&app.ui, SLIDERS[0])
            .unwrap()
            .part(fret_base::PartId("thumb"))
            .unwrap();
        let rect = app.ui.tree.bounds(thumb).unwrap();
        let mut point = [rect.x + rect.width / 2.0, rect.y + rect.height / 2.0];
        let id = PointerId::Mouse;
        assert!(app.dispatch(PointerPhase::Down(PointerButton::Primary).at(id, point))?);
        point[0] += 80.0;
        assert!(app.dispatch(PointerPhase::Move([80.0, 0.0]).at(id, point))?);
        let draft = state(&app);
        assert!(draft > 3200.0);
        let edit = app
            .planner
            .control_state(&app.ui, SLIDERS[0])
            .unwrap()
            .edit_key()
            .unwrap();
        let first = app.planner.publications;
        assert!(first > 0);
        while !app.planner.complete {
            compile(&mut app)?;
            assert_eq!(app.ui.tree.pointer_capture(id).unwrap().target(), thumb);
            assert_eq!(
                app.planner
                    .control_state(&app.ui, SLIDERS[0])
                    .unwrap()
                    .edit_key(),
                Some(edit)
            );
            assert_eq!(state(&app), draft);
        }
        assert!(app.preserved >= 10);
        assert_eq!(app.preserved, app.planner.publications - first);
        assert_eq!(worker.inner.source(), SOURCE);
        app.dispatch(PointerPhase::Up(PointerButton::Primary).at(id, point))?;
        assert!(app.ui.tree.pointer_capture(id).is_none());
        assert_eq!(state(&app), draft);
        app.command("replay.restart")?;
        assert_eq!(app.planner.cursor, 0);
        assert!(app.planner.content.is_none());
        Ok(())
    }
}
