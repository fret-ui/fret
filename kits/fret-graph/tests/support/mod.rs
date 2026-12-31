use fret_core::{InputEvent, KeyCode, KeyStroke, Modifiers, PointerId, input::PointerPhase};
use fret_graph::{JellyflowFretBridge, jellyflow::*};
use fret_render::Rect;
use fret_test::FretTester;
use std::time::Duration;

pub const PRIMARY: fret_core::PointerButton = fret_core::PointerButton::Primary;
pub const PANE: Rect = Rect::new(0., 0., 640., 360.);
const UI: &str = r#"@fret(1)
export component Main(){
    stack(w:640px,h:360px){render_slot(key:"pane",size:.fill,hit:.opaque,focusable:true,a11y_label:"Graph")}
}"#;

pub struct Canvas {
    pub ui: FretTester,
    pub bridge: JellyflowFretBridge,
    now: u64,
}
impl Canvas {
    pub fn new(store: GraphStore, mut engine: CanvasEngine) -> Self {
        let mut ui = FretTester::mount(
            fret_data::parse_blueprint(UI).unwrap(),
            "Main",
            (640., 360.),
            fret_base::CONTROL_TAGS,
        )
        .unwrap();
        ui.tree
            .set_shortcut_platform(fret_core::input::ShortcutPlatform::Control);
        ui.pump(Duration::ZERO).unwrap();
        let pane = ui.tree.find_by_key(ui.root(), "pane").unwrap();
        engine.hide_minimap_override();
        let bridge = ui
            .with_mount(|t, _, _, m| JellyflowFretBridge::mount(t, m, pane, engine, store).unwrap())
            .unwrap();
        let mut canvas = Self { ui, bridge, now: 0 };
        canvas.frame();
        canvas
    }
    pub fn frame(&mut self) -> &FramePlan {
        self.bridge.update_frame(PANE, |_, _, _| {}).unwrap()
    }
    pub fn send(&mut self, event: InputEvent) -> CanvasEffects {
        self.now += 16_000_000;
        let root = self.ui.root();
        let response = self.ui.dispatch_raw(event.clone());
        let effects =
            self.bridge
                .handle_input(&mut self.ui.tree, root, &event, &response, self.now, false);
        self.frame();
        effects
    }
    pub fn pointer(&mut self, phase: PointerPhase, point: [f32; 2]) -> CanvasEffects {
        self.send(phase.at(PointerId::Mouse, point))
    }
    pub fn key(&mut self, key: KeyCode, modifiers: Modifiers) -> CanvasEffects {
        self.send(InputEvent::KeyDown {
            stroke: KeyStroke::logical(key, modifiers),
            repeat: false,
        })
    }
    pub fn pick(&self, [x, y]: [f32; 2]) -> HitTarget {
        self.bridge.frame().unwrap().hit_plan.pick(
            self.bridge.engine().view(),
            self.bridge.store(),
            ViewPoint::new(x, y),
        )
    }
}
